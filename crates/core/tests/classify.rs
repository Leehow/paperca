//! The classify stage over a temp directory, with a scripted judge (no model, no network).

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::{DocTypeAnswer, Library, ListingInfo, PaperJudge, RunOptions, UnresolvedGroup, Verdict};
use paperca_store::Store;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

/// Judges by the first words of the head text; counts calls; can be switched off.
struct Scripted {
    version: &'static str,
    down: AtomicBool,
    head_calls: AtomicUsize,
    name_calls: AtomicUsize,
}

impl Scripted {
    fn new(version: &'static str) -> Arc<Self> {
        Arc::new(Scripted {
            version,
            down: AtomicBool::new(false),
            head_calls: AtomicUsize::new(0),
            name_calls: AtomicUsize::new(0),
        })
    }
}

fn ans(label: &str, p: f32, paper: &str) -> DocTypeAnswer {
    DocTypeAnswer {
        label: label.into(),
        probabilities: BTreeMap::new(),
        confidence: 0.8,
        p_paper: p,
        paper_label: paper.into(),
    }
}

impl PaperJudge for Scripted {
    fn likely_paper_from_listing(&self, i: &ListingInfo) -> Verdict {
        self.try_likely_paper_from_listing(i).unwrap_or_else(Verdict::unsure)
    }
    fn doc_type_from_head(&self, h: &str, f: &str) -> DocTypeAnswer {
        self.try_doc_type_from_head(h, f).unwrap()
    }
    fn try_likely_paper_from_listing(&self, _: &ListingInfo) -> Option<Verdict> {
        self.name_calls.fetch_add(1, Ordering::SeqCst);
        (!self.down.load(Ordering::SeqCst)).then(|| Verdict { confidence: 0.95, ..Verdict::new(0.03, "not_paper") })
    }
    fn try_doc_type_from_head(&self, head: &str, _: &str) -> Option<DocTypeAnswer> {
        self.head_calls.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            return None;
        }
        Some(if head.contains("Zebrafish") {
            ans("journal_article", 0.9, "paper")
        } else {
            ans("supplementary_material", 0.02, "not_paper")
        })
    }
    fn version(&self) -> Option<String> {
        Some(self.version.into())
    }
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, Library) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("notes.pdf"), make_pdf(&["Notes on gradients", BODY, BODY])).unwrap();
    std::fs::write(docs.join("paper.pdf"), make_pdf(&["Zebrafish Fin Regeneration", BODY, BODY])).unwrap();
    std::fs::write(docs.join("bad.pdf"), b"this is not a pdf at all").unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let lib = Library::new(Store::open(data.join("paperca.db")).unwrap(), data);
    (tmp, docs, lib)
}

fn opts(docs: &std::path::Path) -> RunOptions {
    RunOptions { scan_roots: vec![docs.to_path_buf()], ..Default::default() }
}

type Row = (String, Option<String>, Option<String>);

fn group(lib: &Library, g: UnresolvedGroup) -> Vec<Row> {
    lib.list_unresolved(0, 50, Some(g))
        .unwrap()
        .items
        .into_iter()
        .map(|u| (u.path.rsplit(std::path::is_separator).next().unwrap().to_string(), u.decided_by, u.doc_type))
        .collect()
}

fn row(name: &str, by: &str, doc: Option<&str>) -> Row {
    (name.into(), Some(by.into()), doc.map(Into::into))
}

#[tokio::test]
async fn classify_stage_groups_unresolved_files_and_only_redoes_work_when_the_version_changes() {
    let (_tmp, docs, lib) = setup();
    let j = Scripted::new("v1");
    lib.set_paper_judge(j.clone());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let r = lib.run_pipeline(opts(&docs), move |p| s2.lock().unwrap().push(p.stage.as_str()), || {}).await.unwrap();
    assert!(seen.lock().unwrap().contains(&"classify"));
    assert_eq!((r.classified, r.classify_failed), (3, 0));

    assert_eq!(group(&lib, UnresolvedGroup::Likely), [row("paper.pdf", "head", Some("journal_article"))]);
    assert_eq!(group(&lib, UnresolvedGroup::Supplement), [row("notes.pdf", "head", Some("supplementary_material"))]);
    // the unreadable file has no text: judged by its name, which may not dismiss it
    assert!(group(&lib, UnresolvedGroup::NotPaper).is_empty());
    assert_eq!(group(&lib, UnresolvedGroup::Unsure), [row("bad.pdf", "name", None)]);
    assert_eq!(j.head_calls.load(Ordering::SeqCst), 2, "the head step ran once per readable file");
    assert_eq!(j.name_calls.load(Ordering::SeqCst), 1, "name-only just for the file without text");

    // same version: nothing is judged again
    let r2 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r2.classified, 0);
    assert_eq!(j.head_calls.load(Ordering::SeqCst), 2);

    // a new model/prompt version judges everything again
    let j2 = Scripted::new("v2");
    lib.set_paper_judge(j2.clone());
    let r3 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r3.classified, 3);
    assert_eq!(j2.head_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_unavailable_judge_stores_nothing_and_is_retried() {
    let (_tmp, docs, lib) = setup();
    let j = Scripted::new("v1");
    j.down.store(true, Ordering::SeqCst);
    lib.set_paper_judge(j.clone());
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.classified, r.classify_failed), (0, 3));
    assert_eq!(group(&lib, UnresolvedGroup::Unsure).len(), 3, "not judged yet counts as unsure");
    j.down.store(false, Ordering::SeqCst);
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.classified, r.classify_failed), (3, 0));
}

#[tokio::test]
async fn without_a_versioned_judge_the_stage_is_skipped() {
    let (_tmp, docs, lib) = setup();
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.classified, r.classify_failed), (0, 0));
    assert_eq!(group(&lib, UnresolvedGroup::Unsure).len(), 3);
}
