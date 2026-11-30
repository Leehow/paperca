//! Offline end-to-end run of the iCloud download job with a fake downloader: temp files stand
//! in for iCloud, nothing touches the real iCloud Drive.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::{
    DocTypeAnswer, DownloadOptions, FileState, IcloudBackend, IcloudProgress, Library, ListingInfo, PaperJudge,
    Spotlight, SpotMeta, Verdict,
};
use paperca_store::{Author, FileRole, FoundFileRow, Store, WorkMeta};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn make_pdf(lines: &[&str]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let res = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
    let mut ops = vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 11.into()])];
    for (i, l) in lines.iter().enumerate() {
        let (x, y) = if i == 0 { (50, 750) } else { (0, -16) };
        ops.push(Operation::new("Td", vec![x.into(), y.into()]));
        ops.push(Operation::new("Tj", vec![Object::string_literal(*l)]));
    }
    ops.push(Operation::new("ET", vec![]));
    let cid = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
    let pid = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Resources" => res,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![pid.into()], "Count" => 1 }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

const BODY: &str = "We describe how a morphogen gradient patterns tissue during early development of the embryo.";

/// Files "arrive" a few polls after `start_download`; `never` ones never do.
struct FakeBackend {
    contents: HashMap<PathBuf, Vec<u8>>,
    never: Vec<PathBuf>,
    polls: Mutex<HashMap<PathBuf, usize>>,
    started: Mutex<Vec<PathBuf>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl FakeBackend {
    fn new(contents: HashMap<PathBuf, Vec<u8>>, never: Vec<PathBuf>) -> Arc<Self> {
        Arc::new(FakeBackend {
            contents,
            never,
            polls: Mutex::default(),
            started: Mutex::default(),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
        })
    }
}

impl IcloudBackend for FakeBackend {
    fn start_download(&self, path: &Path) -> Result<(), String> {
        self.started.lock().unwrap().push(path.to_path_buf());
        self.polls.lock().unwrap().insert(path.to_path_buf(), 0);
        let n = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(n, Ordering::SeqCst);
        Ok(())
    }

    fn state(&self, path: &Path) -> Result<FileState, String> {
        if path.exists() {
            let m = std::fs::metadata(path).map_err(|e| e.to_string())?;
            return Ok(FileState { dataless: false, size: m.len() });
        }
        let body = self.contents.get(path).ok_or("no such file")?;
        let mut polls = self.polls.lock().unwrap();
        match polls.get_mut(path) {
            Some(n) if !self.never.contains(&path.to_path_buf()) => {
                *n += 1;
                if *n >= 2 {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, body).unwrap();
                    self.in_flight.fetch_sub(1, Ordering::SeqCst);
                    return Ok(FileState { dataless: false, size: body.len() as u64 });
                }
            }
            _ => {}
        }
        Ok(FileState { dataless: true, size: body.len() as u64 })
    }
}

struct FakeJudge {
    doc_types: HashMap<&'static str, (&'static str, f32)>,
}

impl PaperJudge for FakeJudge {
    fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
        Verdict::unsure()
    }
    fn doc_type_from_head(&self, _head: &str, file_name: &str) -> DocTypeAnswer {
        let (label, confidence) = self.doc_types.get(file_name).copied().unwrap_or(("not_scholarly", 0.9));
        DocTypeAnswer {
            label: label.into(),
            probabilities: BTreeMap::new(),
            confidence,
            p_paper: 0.0,
            paper_label: "unsure".into(),
        }
    }
}

struct NoSpot;
impl Spotlight for NoSpot {
    fn metadata(&self, _: &Path) -> SpotMeta {
        SpotMeta::default()
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    cloud: PathBuf,
    papers: PathBuf,
    lib: Library,
    backend: Arc<FakeBackend>,
    names: Vec<&'static str>,
}

fn paths(f: &Fixture, names: &[&str]) -> Vec<String> {
    names.iter().map(|n| f.cloud.join(n).to_string_lossy().into_owned()).collect()
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let cloud = tmp.path().join("cloud");
    let papers = tmp.path().join("Papers");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let lib = Library::new(Store::open(data.join("paperca.db")).unwrap(), data);
    lib.store().library().set_library_root(&papers).unwrap();

    let names = vec!["resolved.pdf", "typed.pdf", "weak.pdf", "receipt.pdf", "stuck.pdf"];
    let mut contents = HashMap::new();
    for (i, n) in names.iter().enumerate() {
        let unique = format!("unique-sentinel-{i}");
        contents.insert(cloud.join(n), make_pdf(&[&format!("Document {i}"), BODY, BODY, BODY, &unique]));
    }
    // placeholders in the database (files absent on disk, like dataless files nobody opened)
    for (p, body) in &contents {
        lib.store()
            .files()
            .upsert_found(&FoundFileRow {
                path: p.to_string_lossy().into_owned(),
                size: body.len() as i64,
                mtime_ms: 1,
                dev: 1,
                inode: body.len() as i64 + p.to_string_lossy().len() as i64,
                dataless: true,
                where_from: None,
                role: FileRole::Linked,
            })
            .unwrap();
    }
    // "resolved.pdf" belongs to a work the metadata stage already knows (by its content hash).
    let scratch = tmp.path().join("scratch.pdf");
    std::fs::write(&scratch, &contents[&cloud.join("resolved.pdf")]).unwrap();
    let sha = paperca_scan::hash_file(&scratch).unwrap();
    lib.store().blobs().ensure(&sha, 1).unwrap();
    let wid = lib
        .store()
        .works()
        .upsert_resolved(
            &WorkMeta {
                title: Some("Zebrafish: Fin/Regeneration".into()),
                doi: Some("10.1/zfin".into()),
                year: Some(2020),
                authors: vec![Author { family: Some("Doe".into()), given: Some("Jane".into()), orcid: None }],
                ..Default::default()
            },
            &[],
        )
        .unwrap();
    lib.store().works().link_blob(&sha, wid, None).unwrap();

    let backend = FakeBackend::new(contents, vec![cloud.join("stuck.pdf")]);
    lib.set_icloud_backend(backend.clone());
    lib.set_spotlight(Arc::new(NoSpot));
    lib.set_paper_judge(Arc::new(FakeJudge {
        doc_types: HashMap::from([
            ("typed.pdf", ("preprint", 0.93)),
            ("weak.pdf", ("journal_article", 0.60)),
            ("receipt.pdf", ("not_scholarly", 0.99)),
        ]),
    }));
    Fixture { _tmp: tmp, cloud, papers, lib, backend, names }
}

fn quick() -> DownloadOptions {
    DownloadOptions { poll: Duration::from_millis(15), timeout: Duration::from_millis(600), ..Default::default() }
}

#[tokio::test]
async fn downloads_runs_stages_and_copies_only_papers() {
    let f = fixture();
    let events: Arc<Mutex<Vec<IcloudProgress>>> = Arc::default();
    let e2 = events.clone();
    let mut want = paths(&f, &f.names);
    want.push("/not/an/icloud/file.pdf".into());

    let s = f
        .lib
        .download_icloud(want, quick(), move |p| e2.lock().unwrap().push(p), || {})
        .await
        .unwrap();

    assert_eq!(s.requested, 6);
    assert_eq!(s.downloaded, 4);
    assert_eq!(s.papers, 2, "resolved work + confident doc type; weak and receipt are not");
    assert_eq!(s.copied, 2);
    assert!(!s.cancelled);
    assert!(s.library_root.ends_with("Papers"));
    let failed: Vec<&str> = s.failures.iter().map(|x| x.path.rsplit(std::path::is_separator).next().unwrap()).collect();
    assert!(failed.contains(&"stuck.pdf") && failed.contains(&"file.pdf"), "{failed:?}");
    assert!(s.failures.iter().any(|x| x.error.contains("did not finish")));
    assert!(s.failures.iter().any(|x| x.error.contains("not a known iCloud placeholder")));

    // library copies named from the work / the file, originals untouched
    let resolved = f.papers.join("2020").join("Doe2020-Zebrafish-Fin-Regeneration.pdf");
    let typed = f.papers.join("_no-year").join("typed.pdf");
    assert!(resolved.exists() && typed.exists());
    for n in ["resolved.pdf", "typed.pdf", "weak.pdf", "receipt.pdf"] {
        assert!(f.cloud.join(n).exists(), "{n} stays in iCloud");
    }
    assert!(!f.papers.join("_no-year").join("weak.pdf").exists());
    assert!(!f.papers.join("_no-year").join("receipt.pdf").exists());

    // registered as managed files of the same blob, journaled as committed copies
    let store = f.lib.store();
    let orig = store.files().by_path(f.cloud.join("resolved.pdf").to_str().unwrap()).unwrap().unwrap();
    let copy = store.files().by_path(resolved.to_str().unwrap()).unwrap().unwrap();
    assert_eq!(orig.blob_sha, copy.blob_sha);
    assert!(!orig.dataless);
    assert!(store.icloud().has_managed_copy(copy.blob_sha.as_deref().unwrap()).unwrap());
    assert!(store.moves().planned().unwrap().is_empty());
    let j = store.moves().get(1).unwrap().unwrap();
    assert_eq!((j.kind.as_str(), j.phase.as_str()), ("copy", "committed"));
    // the doc-type answers were recorded on the blobs
    let typed_blob = store.icloud().blob_for_path(f.cloud.join("typed.pdf").to_str().unwrap()).unwrap().unwrap();
    assert_eq!(typed_blob.doc_type.as_deref(), Some("preprint"));

    // only the stuck file is still listed as a placeholder
    let left = store.icloud().placeholders().unwrap();
    assert_eq!(left.len(), 1);
    assert!(left[0].path.ends_with("stuck.pdf"));

    // progress: stages in pipeline order, at most 3 requests in flight, ends with done
    let ev = events.lock().unwrap();
    let mut order: Vec<&str> = Vec::new();
    for e in ev.iter() {
        if order.last() != Some(&e.stage) {
            order.push(e.stage);
        }
    }
    assert_eq!(order, ["download", "hash", "inspect", "metadata", "copy", "index", "done"], "{order:?}");
    let last_dl = ev.iter().rev().find(|e| e.stage == "download").unwrap();
    assert_eq!((last_dl.done, last_dl.total), (5, 5));
    assert!(last_dl.bytes_done > 0 && last_dl.bytes_done <= last_dl.bytes_total);
    assert!(f.backend.max_in_flight.load(Ordering::SeqCst) <= 3);
    assert!(f.backend.max_in_flight.load(Ordering::SeqCst) >= 2, "downloads overlap");
}

#[tokio::test]
async fn a_second_run_does_not_copy_again() {
    let f = fixture();
    let ok = ["resolved.pdf", "typed.pdf"];
    f.lib.download_icloud(paths(&f, &ok), quick(), |_| {}, || {}).await.unwrap();
    // Pretend the scan flagged them as placeholders again (e.g. iCloud evicted them).
    for n in ok {
        let p = f.cloud.join(n);
        let m = std::fs::metadata(&p).unwrap();
        f.lib
            .store()
            .files()
            .upsert_found(&FoundFileRow {
                path: p.to_string_lossy().into_owned(),
                size: m.len() as i64,
                mtime_ms: 1,
                dev: 1,
                inode: 12345,
                dataless: true,
                where_from: None,
                role: FileRole::Linked,
            })
            .unwrap();
        std::fs::remove_file(&p).unwrap(); // the placeholder has no local bytes
    }
    let s = f.lib.download_icloud(paths(&f, &ok), quick(), |_| {}, || {}).await.unwrap();
    assert_eq!((s.downloaded, s.papers, s.copied, s.already_in_library), (2, 2, 0, 2), "{s:?}");
    let n = std::fs::read_dir(f.papers.join("_no-year")).unwrap().count();
    assert_eq!(n, 1, "no duplicate or -2 copy");
}

#[tokio::test]
async fn cancel_stops_waiting_downloads_and_reports_it() {
    let f = fixture();
    let lib2 = f.lib.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        lib2.cancel_run();
    });
    let opts = DownloadOptions { timeout: Duration::from_secs(60), poll: Duration::from_millis(10), ..Default::default() };
    let t = std::time::Instant::now();
    let s = f.lib.download_icloud(paths(&f, &["stuck.pdf"]), opts, |_| {}, || {}).await.unwrap();
    canceller.await.unwrap();
    assert!(s.cancelled);
    assert_eq!(s.downloaded, 0);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(!f.lib.is_running(), "guard released");
    // a later job can start
    let s = f.lib.download_icloud(paths(&f, &["receipt.pdf"]), quick(), |_| {}, || {}).await.unwrap();
    assert_eq!(s.downloaded, 1);
    assert!(!s.cancelled);
}

#[tokio::test]
async fn only_one_job_at_a_time() {
    let f = fixture();
    let lib2 = f.lib.clone();
    let p = paths(&f, &["receipt.pdf"]);
    let first = tokio::spawn(async move { lib2.download_icloud(p, quick(), |_| {}, || {}).await });
    while !f.lib.is_running() {
        tokio::task::yield_now().await;
    }
    assert!(f.lib.download_icloud(paths(&f, &["typed.pdf"]), quick(), |_| {}, || {}).await.is_err());
    first.await.unwrap().unwrap();
}
