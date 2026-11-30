//! Stage `ocr` and OCR in the full text, with a fake engine (this test binary swaps the
//! process-wide engine, so it lives in its own file). No identifiers: no network.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::{Library, RunOptions, Stage, set_ocr_engine};
use paperca_pdf::{OcrEngine, OcrPage};
use paperca_store::{FieldSource, Store, WorkMeta};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// `pages` pages; page `i` carries `text[i]` as its text layer (empty = scanned page).
fn make_pdf(text: &[&str]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let res = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
    let mut kids: Vec<Object> = Vec::new();
    for t in text {
        let mut ops = vec![];
        if !t.is_empty() {
            ops.push(Operation::new("BT", vec![]));
            ops.push(Operation::new("Tf", vec!["F1".into(), 11.into()]));
            ops.push(Operation::new("Td", vec![50.into(), 750.into()]));
            for chunk in t.as_bytes().chunks(80) {
                ops.push(Operation::new("Tj", vec![Object::string_literal(chunk.to_vec())]));
                ops.push(Operation::new("Td", vec![0.into(), (-14).into()]));
            }
            ops.push(Operation::new("ET", vec![]));
        }
        let cid = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Resources" => res,
        });
        kids.push(pid.into());
    }
    let n = kids.len() as i64;
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => n }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

const ARTICLE: &str = "Bone formation in experimental myositis ossificans was studied by light and electron \
    microscopy in rabbits whose hind limb was immobilized and passively mobilized every day.";

/// Reads `ARTICLE` + the page number off every page, except from files named `icon*`.
#[derive(Default)]
struct Fake {
    calls: Mutex<HashMap<(String, u32), usize>>,
}

impl OcrEngine for Fake {
    fn version(&self) -> &str {
        "fake-1"
    }
    fn ocr_pages(&self, path: &Path, pages: &[u32]) -> paperca_pdf::Result<Vec<OcrPage>> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut calls = self.calls.lock().unwrap();
        Ok(pages
            .iter()
            .map(|&n| {
                *calls.entry((name.clone(), n)).or_default() += 1;
                let text = if name.starts_with("icon") { String::new() } else { format!("{ARTICLE} {ARTICLE} quokka{n}") };
                OcrPage { n, text, confidence: 0.9, lines: 2, ..Default::default() }
            })
            .collect())
    }
}

fn fake() -> Arc<Fake> {
    static F: OnceLock<Arc<Fake>> = OnceLock::new();
    let f = F.get_or_init(|| Arc::new(Fake::default())).clone();
    set_ocr_engine(Some(f.clone()));
    f
}

fn calls(f: &Fake, file: &str, page: u32) -> usize {
    f.calls.lock().unwrap().get(&(file.to_string(), page)).copied().unwrap_or(0)
}

fn setup(files: &[(&str, Vec<u8>)]) -> (tempfile::TempDir, PathBuf, Library) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for (name, bytes) in files {
        std::fs::write(docs.join(name), bytes).unwrap();
    }
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let store = Store::open(data.join("paperca.db")).unwrap();
    (tmp, docs, Library::new(store, data))
}

fn opts(docs: &Path) -> RunOptions {
    RunOptions { scan_roots: vec![docs.to_path_buf()], ..Default::default() }
}

fn sha_of(lib: &Library, path: &Path) -> String {
    lib.store().files().by_path(path.to_str().unwrap()).unwrap().unwrap().blob_sha.unwrap()
}

/// Text quality of an unresolved blob as the unresolved list shows it.
fn quality(lib: &Library, sha: &str) -> Option<String> {
    let un = lib.list_unresolved(0, 100, None).unwrap();
    un.items.into_iter().find(|u| u.sha256 == sha).and_then(|u| u.text_quality)
}

#[tokio::test]
async fn scanned_head_is_ocrd_once_then_full_text_reuses_it() {
    let f = fake();
    let body = ARTICLE.repeat(3);
    // One good page and a blank one: the two-page head is thin, only the blank page is read.
    let half = ARTICLE.repeat(2);
    let (_tmp, docs, lib) = setup(&[
        ("scan.pdf", make_pdf(&["", "", ""])),
        ("mixed.pdf", make_pdf(&[&half, ""])),
        ("text.pdf", make_pdf(&[&body, &body])),
    ]);
    let stages = Arc::new(Mutex::new(Vec::new()));
    let s2 = stages.clone();
    let r = lib.run_pipeline(opts(&docs), move |p| s2.lock().unwrap().push(p.stage), || {}).await.unwrap();
    assert_eq!((r.inspected, r.ocr_text, r.ocr_no_text, r.ocr_failed), (3, 2, 0, 0), "{r:?}");
    let st = stages.lock().unwrap().clone();
    let pos = |s: Stage| st.iter().position(|x| *x == s).unwrap();
    assert!(pos(Stage::Inspect) < pos(Stage::Ocr) && pos(Stage::Ocr) < pos(Stage::Metadata));

    let scan = sha_of(&lib, &docs.join("scan.pdf"));
    let head = std::fs::read_to_string(lib.parsed_dir().join(&scan).join("head.txt")).unwrap();
    assert!(head.contains("quokka1") && head.contains("quokka2") && !head.contains("quokka3"), "{head}");
    assert_eq!(quality(&lib, &scan).as_deref(), Some("good"));
    // mixed: page 1 keeps its text layer, page 2 is OCR'd
    let mixed = sha_of(&lib, &docs.join("mixed.pdf"));
    let head = std::fs::read_to_string(lib.parsed_dir().join(&mixed).join("head.txt")).unwrap();
    assert!(head.contains("passively mobilized") && head.contains("quokka2") && !head.contains("quokka1"), "{head}");
    assert_eq!(calls(&f, "mixed.pdf", 1), 0);
    assert_eq!(calls(&f, "text.pdf", 1) + calls(&f, "text.pdf", 2), 0, "a good text layer is never OCR'd");

    // same engine version: nothing is OCR'd again
    let r2 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r2.ocr_text + r2.ocr_no_text, 0);
    assert_eq!(calls(&f, "scan.pdf", 1), 1);

    // the scan becomes a work: its full text gets OCR for every page, head pages from the cache
    let meta = WorkMeta { title: Some("Bone formation in experimental myositis ossificans".into()), ..Default::default() };
    let prov = [FieldSource { field: "title".into(), source: "crossref".into(), confidence: 0.9 }];
    let wid = lib.store().works().upsert_resolved(&meta, &prov).unwrap();
    lib.store().works().link_blob(&scan, wid, None).unwrap();
    let r3 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r3.text_extracted, 1);
    assert_eq!((calls(&f, "scan.pdf", 1), calls(&f, "scan.pdf", 3)), (1, 1));
    let pages = lib.page_texts(wid).unwrap();
    assert_eq!(pages.len(), 3);
    assert!(pages.iter().all(|(n, t)| t.contains(&format!("quokka{n}"))), "{pages:?}");
    assert_eq!(lib.search("quokka3", None, None, 0, 10).unwrap().total, 1, "OCR text is searchable");
    let note = std::fs::read_to_string(lib.parsed_dir().join(&scan).join("pages.ocr.json")).unwrap();
    assert!(note.contains("fake-1"), "{note}");
}

#[tokio::test]
async fn ocr_that_reads_nothing_keeps_the_blob_as_it_was() {
    let f = fake();
    let (_tmp, docs, lib) = setup(&[("icon-app.pdf", make_pdf(&[""]))]);
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.ocr_text, r.ocr_no_text), (0, 1));
    let sha = sha_of(&lib, &docs.join("icon-app.pdf"));
    assert_eq!(quality(&lib, &sha).as_deref(), Some("empty"));
    let r2 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r2.ocr_no_text, 0, "recorded at this version");
    assert_eq!(calls(&f, "icon-app.pdf", 1), 1);
}
