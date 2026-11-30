//! Offline end-to-end run of the pipeline over a temp directory. No identifier appears in
//! any file, so no network request is made; resolved works are inserted through the store.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::{Library, RunOptions, Stage, WorkSort};
use paperca_store::{Author, FieldSource, Store, WorkMeta};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

fn setup() -> (tempfile::TempDir, PathBuf, Library) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let a = make_pdf(&["Notes on gradients", BODY, BODY, BODY, BODY]);
    std::fs::write(docs.join("a.pdf"), &a).unwrap();
    std::fs::write(docs.join("a-copy.pdf"), &a).unwrap();
    std::fs::write(docs.join("paper.pdf"), make_pdf(&["Zebrafish Fin Regeneration", BODY, BODY, BODY, BODY, "unique-sentinel-xylophone"])).unwrap();
    std::fs::write(docs.join("bad.pdf"), b"this is not a pdf at all").unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let store = Store::open(data.join("paperca.db")).unwrap();
    (tmp, docs, Library::new(store, data))
}

fn opts(docs: &Path) -> RunOptions {
    RunOptions { scan_roots: vec![docs.to_path_buf()], ..Default::default() }
}

#[tokio::test]
async fn pipeline_is_resumable_idempotent_and_searchable() {
    let (_tmp, docs, lib) = setup();
    let events = Arc::new(Mutex::new(Vec::new()));
    let changed = Arc::new(Mutex::new(0usize));
    let (e2, c2) = (events.clone(), changed.clone());
    let r = lib
        .run_pipeline(opts(&docs), move |p| e2.lock().unwrap().push(p.stage), move || *c2.lock().unwrap() += 1)
        .await
        .unwrap();
    assert!(!r.cancelled);
    assert_eq!(r.pdfs_found, 4);
    assert_eq!(r.hashed, 4);
    assert_eq!(r.inspected, 2, "a.pdf (+copy, one blob) and paper.pdf");
    assert_eq!(r.inspect_failed, 1, "bad.pdf is unreadable, not fatal");
    assert_eq!(r.with_identifiers, 0);
    assert_eq!(r.resolved + r.unresolved + r.lookup_failed, 0, "nothing to look up");
    assert_eq!(events.lock().unwrap().last(), Some(&Stage::Done));

    // Everything is unresolved: no identifiers (2 blobs) and one unreadable.
    let un = lib.list_unresolved(0, 50, None).unwrap();
    assert_eq!(un.total, 3);
    let mut reasons: Vec<_> = un.items.iter().map(|u| u.reason.as_str()).collect();
    reasons.sort();
    assert_eq!(reasons, ["no identifier", "no identifier", "unreadable"]);
    let dups = lib.list_duplicates().unwrap();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].paths.len(), 2);

    // A resolved work arrives (as the metadata stage would produce it); a rerun indexes it.
    let sha = lib
        .store()
        .files()
        .by_path(docs.join("paper.pdf").to_str().unwrap())
        .unwrap()
        .unwrap()
        .blob_sha
        .unwrap();
    let meta = WorkMeta {
        title: Some("Zebrafish Fin Regeneration".into()),
        doi: Some("10.1/zfin".into()),
        year: Some(2020),
        authors: vec![Author { family: Some("Doe".into()), given: Some("Jane".into()), orcid: None }],
        ..Default::default()
    };
    let prov = [FieldSource { field: "title".into(), source: "crossref".into(), confidence: 0.9 }];
    let wid = lib.store().works().upsert_resolved(&meta, &prov).unwrap();
    lib.store().works().link_blob(&sha, wid, None).unwrap();

    let r2 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r2.hashed, r2.inspected, r2.inspect_failed), (0, 0, 0), "finished work is skipped");
    assert_eq!(r2.indexed, 1);
    assert_eq!(r2.text_extracted, 1);
    assert!(lib.parsed_dir().join(&sha).join("pages.jsonl").exists());
    assert!(lib.parsed_dir().join(&sha).join("head.txt").exists());

    // Title and full-text (not in title/abstract) are both searchable.
    let by_title = lib.search("zebrafish", None, None, 0, 10).unwrap();
    assert_eq!(by_title.items.first().map(|h| h.work.id), Some(wid));
    let by_body = lib.search("xylophone", None, None, 0, 10).unwrap();
    assert_eq!(by_body.total, 1);
    assert_eq!(by_body.items[0].work.file_count, 1);
    assert_eq!(lib.search("zebrafish", Some(2021), None, 0, 10).unwrap().total, 0);

    // Third run: nothing left to do.
    let r3 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r3.indexed, r3.text_extracted, r3.inspected), (0, 0, 0));

    // Detail and listing shapes.
    let d = lib.get_work(wid).unwrap();
    assert_eq!(d.summary.title, "Zebrafish Fin Regeneration");
    assert_eq!(d.files.len(), 1);
    assert!(d.files[0].present);
    let list = lib.list_works(0, 10, WorkSort::AddedDesc, false).unwrap();
    assert_eq!(list.total, 1);
    let stats = lib.stats().unwrap();
    assert_eq!((stats.papers, stats.unresolved, stats.duplicate_groups), (1, 2, 1));
    assert!(stats.last_scan_at.is_some() && !stats.running);
    assert!(lib.check_known_path(docs.join("a.pdf").to_str().unwrap()).is_ok());
    assert!(lib.check_known_path("/etc/passwd").is_err());

    // Page text: from the cache, and re-extracted (and re-cached) when the cache is gone.
    let pages = lib.page_texts(wid).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].0, 1);
    assert!(pages[0].1.contains("xylophone"));
    let cache = lib.parsed_dir().join(&sha).join("pages.jsonl");
    std::fs::remove_file(&cache).unwrap();
    assert_eq!(lib.page_texts(wid).unwrap(), pages);
    assert!(cache.exists());
    assert!(lib.page_texts(9999).is_err());
}

#[tokio::test]
async fn deleted_index_is_rebuilt_from_the_database() {
    let (_tmp, docs, lib) = setup();
    lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    let sha = lib.store().files().by_path(docs.join("paper.pdf").to_str().unwrap()).unwrap().unwrap().blob_sha.unwrap();
    let wid = lib
        .store()
        .works()
        .upsert_resolved(&WorkMeta { title: Some("Zebrafish Fin Regeneration".into()), doi: Some("10.1/z".into()), ..Default::default() }, &[])
        .unwrap();
    lib.store().works().link_blob(&sha, wid, None).unwrap();
    lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(lib.search("zebrafish", None, None, 0, 5).unwrap().total, 1);

    // A fresh Library over the same database with the index directory wiped.
    let data = lib.data_dir().to_path_buf();
    std::fs::remove_dir_all(data.join("index")).unwrap();
    let lib2 = Library::new(Store::open(data.join("paperca.db")).unwrap(), data);
    let r = lib2.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r.indexed, 1);
    assert_eq!(lib2.search("zebrafish", None, None, 0, 5).unwrap().total, 1);
}

#[tokio::test]
async fn only_one_run_at_a_time() {
    let (_tmp, docs, lib) = setup();
    let lib2 = lib.clone();
    let docs2 = docs.clone();
    let first = tokio::spawn(async move { lib2.run_pipeline(opts(&docs2), |_| {}, || {}).await });
    // Wait until the first run holds the guard, then a second must be refused.
    while !lib.is_running() {
        tokio::task::yield_now().await;
    }
    assert!(lib.run_pipeline(opts(&docs), |_| {}, || {}).await.is_err());
    first.await.unwrap().unwrap();
    assert!(!lib.is_running());
}

#[tokio::test]
async fn cancel_stops_and_next_run_continues() {
    let (_tmp, docs, lib) = setup();
    let lib2 = lib.clone();
    // Cancel as soon as the first progress event arrives.
    let r = lib
        .run_pipeline(opts(&docs), move |_| lib2.cancel_run(), || {})
        .await
        .unwrap();
    assert!(r.cancelled);
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert!(!r.cancelled);
    assert_eq!(lib.stats().unwrap().pdfs_seen, 4);
    assert_eq!(lib.list_unresolved(0, 10, None).unwrap().total, 3);
}

fn sha_of(lib: &Library, docs: &Path, name: &str) -> String {
    lib.store().files().by_path(docs.join(name).to_str().unwrap()).unwrap().unwrap().blob_sha.unwrap()
}

#[tokio::test]
async fn user_verdict_runs_one_file_and_not_paper_survives_a_rescan() {
    let (_tmp, docs, lib) = setup();
    lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    let a = sha_of(&lib, &docs, "a.pdf");
    let bad = sha_of(&lib, &docs, "bad.pdf");
    assert!(lib.set_file_verdict(&a, "invoice").is_err());
    assert!(lib.set_file_verdict("missing", "paper").is_err());

    lib.set_file_verdict(&bad, "not_paper").unwrap();
    assert_eq!(lib.list_unresolved(0, 50, None).unwrap().total, 2, "不是论文 leaves the list");
    assert_eq!(lib.file_verdict(&bad).unwrap().unwrap().verdict.as_deref(), Some("not_paper"));

    lib.set_file_verdict(&a, "paper").unwrap();
    let r = lib
        .run_pipeline(RunOptions { only_sha: Some(a.clone()), ..Default::default() }, |_| {}, || {})
        .await
        .unwrap();
    assert_eq!(r.pdfs_found, 0, "a verdict run does not walk the disk");
    assert_eq!(r.hashed, 0);
    assert_eq!(r.inspected, 0, "other files are not inspected again");
    let likely = lib.list_unresolved(0, 50, Some(paperca_core::UnresolvedGroup::Likely)).unwrap();
    let row = likely.items.iter().find(|u| u.sha256 == a).expect("the user's paper stays visible");
    assert_eq!(row.user_verdict.as_deref(), Some("paper"));
    // No bulk model here, so the file does not become a work. The PDF has no identifier,
    // so the run does not ask the network either.

    lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    let again = lib.list_unresolved(0, 50, None).unwrap();
    assert!(again.items.iter().all(|u| u.sha256 != bad), "a rescan does not judge it again");
    assert_eq!(lib.file_verdict(&bad).unwrap().unwrap().verdict.as_deref(), Some("not_paper"));

    lib.clear_file_verdict(&bad).unwrap();
    assert_eq!(lib.list_unresolved(0, 50, None).unwrap().total, 3, "undo puts it back");
    assert!(lib.file_verdict(&bad).unwrap().unwrap().verdict.is_none());
}
