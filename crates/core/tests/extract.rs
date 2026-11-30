//! The extract stage over a temp directory with a scripted classify judge, a scripted LLM and a
//! fake title search: no model, no network.

use futures::future::BoxFuture;
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::{
    DocTypeAnswer, ExtractModel, ExtractOptions, Library, ListingInfo, PaperJudge, RunOptions, TitleLookup,
    UnresolvedGroup, Verdict,
};
use paperca_llm::{ChatRequest, Message};
use paperca_meta::{Author, FieldSource, Resolved, TitleMatch, TitleQuery, TitleSource, WorkMeta};
use paperca_store::Store;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

const ABSTRACT: &str = "We describe how a morphogen gradient patterns tissue during early development of the embryo.";

/// The local judge: `UNSURE` in the first page -> unsure 0.45, `LOWP` -> unsure 0.2, else paper.
struct Judge;

impl PaperJudge for Judge {
    fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
        Verdict::unsure()
    }
    fn doc_type_from_head(&self, head: &str, _: &str) -> DocTypeAnswer {
        let (p, label) = if head.contains("UNSURE") {
            (0.45, "unsure")
        } else if head.contains("LOWP") {
            (0.2, "unsure")
        } else {
            (0.9, "paper")
        };
        DocTypeAnswer {
            label: "journal_article".into(),
            probabilities: BTreeMap::new(),
            confidence: 0.8,
            p_paper: p,
            paper_label: label.into(),
        }
    }
    fn version(&self) -> Option<String> {
        Some("judge-v1".into())
    }
}

fn reply(title: &str, authors: &[&str], year: i32, abstract_text: Option<&str>) -> String {
    serde_json::json!({
        "is_scholarly": true, "doc_type": "journal_article", "title": title, "title_en": null,
        "authors": authors, "year": year, "venue": "Journal of Fin Biology", "abstract": abstract_text,
        "keywords": ["morphogen"], "language": "en", "doi": null
    })
    .to_string()
}

/// Answers by the file name in the prompt; counts calls per file.
struct Llm {
    id: Mutex<Option<String>>,
    down: AtomicBool,
    calls: Mutex<HashMap<String, usize>>,
    prompts: Mutex<Vec<String>>,
}

impl Llm {
    fn new() -> Arc<Self> {
        Arc::new(Llm {
            id: Mutex::new(Some("test/flash".into())),
            down: AtomicBool::new(false),
            calls: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self, f: &str) -> usize {
        self.calls.lock().unwrap().get(f).copied().unwrap_or(0)
    }
    fn total(&self) -> usize {
        self.calls.lock().unwrap().values().sum()
    }
}

impl ExtractModel for Llm {
    fn model_id(&self) -> Option<String> {
        self.id.lock().unwrap().clone()
    }
    /// Only metadata extraction is scripted; the graph stage's cards and names get no answer.
    fn complete_for<'a>(&'a self, purpose: &'static str, req: &'a ChatRequest) -> BoxFuture<'a, Result<String, String>> {
        if purpose == "extract_meta" {
            self.complete(req)
        } else {
            Box::pin(async move { Err(format!("{purpose}: not scripted")) })
        }
    }
    fn complete<'a>(&'a self, req: &'a ChatRequest) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let Some(Message::User(user)) = req.messages.last() else { panic!("no user message") };
            let file = user.lines().next().unwrap().rsplit(' ').next().unwrap().to_string();
            self.prompts.lock().unwrap().push(user.clone());
            let n = {
                let mut c = self.calls.lock().unwrap();
                let n = c.entry(file.clone()).or_default();
                *n += 1;
                *n
            };
            if self.down.load(Ordering::SeqCst) {
                return Err("connection refused".into());
            }
            Ok(match file.as_str() {
                "grounded.pdf" => reply("Zebrafish Fin Regeneration Requires Retinoic Acid", &["Ana Silva", "Ben Okafor"], 2021, Some(ABSTRACT)),
                "paraphrase.pdf" => reply(
                    "Morphogen Gradients Pattern the Early Embryo",
                    &["Ana Silva"],
                    2021,
                    Some("This study shows that gradients of signalling molecules organise embryonic tissues."),
                ),
                "invented.pdf" => reply("A Unified Theory of Fin Growth in Teleost Fishes", &["Ana Silva"], 2021, None),
                "invoice.pdf" => r#"```json
{"is_scholarly": false, "doc_type": "not_scholarly", "title": "Invoice 2021-114", "authors": [], "year": 2021}
```"#
                    .into(),
                "flaky.pdf" if n == 1 => "Sorry, I cannot produce JSON for this.".into(),
                "flaky.pdf" => reply("Retinoic Acid Signalling in Fin Rays", &["Ben Okafor"], 2021, None),
                "unsure.pdf" => reply("Scale Patterning by Retinoic Acid", &["Ana Silva"], 2021, None),
                "matched.pdf" => reply(
                    "The molecular architecture of cadherins in native epidermal desmosomes",
                    &["Ashraf Al-Amoudi"],
                    2007,
                    None,
                ),
                other => panic!("unexpected file {other}"),
            })
        })
    }
}

/// Knows one record, by title.
struct Lookup {
    calls: AtomicUsize,
}

impl TitleLookup for Lookup {
    fn by_title<'a>(&'a self, q: &'a TitleQuery) -> BoxFuture<'a, paperca_meta::Result<Option<TitleMatch>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if !q.title.contains("cadherins") {
                return Ok(None);
            }
            assert_eq!(q.first_author.as_deref(), Some("Ashraf Al-Amoudi"));
            let meta = WorkMeta {
                title: Some("The molecular architecture of cadherins in native epidermal desmosomes".into()),
                authors: vec![Author {
                    family: Some("Al-Amoudi".into()),
                    given: Some("Ashraf".into()),
                    orcid: Some("0000-0002-3349-1948".into()),
                }],
                year: Some(2007),
                venue: Some("Nature".into()),
                doi: Some("10.1038/nature05994".into()),
                ..Default::default()
            };
            let p = |f: &str, s: &str| FieldSource { field: f.into(), source: s.into(), confidence: 0.95 };
            let provenance = vec![p("title", "crossref_title"), p("authors", "crossref_title"), p("year", "crossref_title"),
                p("venue", "crossref_title"), p("doi", "crossref_title")];
            Ok(Some(TitleMatch {
                resolved: Resolved { meta, provenance, verified: true, published_version_doi: None, title_score: 1.0 },
                source: TitleSource::OpenAlex,
                similarity: 1.0,
            }))
        })
    }
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, Library, Arc<Llm>, Arc<Lookup>) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let w = |name: &str, lines: &[&str]| std::fs::write(docs.join(name), make_pdf(lines)).unwrap();
    w("grounded.pdf", &["Journal of Fin Biology 2021", "Zebrafish Fin Regeneration Requires Retinoic Acid", "Ana Silva, Ben Okafor", "Abstract", ABSTRACT, "Keywords: morphogen"]);
    w("paraphrase.pdf", &["Journal of Fin Biology 2021", "Morphogen Gradients Pattern the Early Embryo", "Ana Silva", "Abstract", ABSTRACT]);
    w("invented.pdf", &["Journal of Fin Biology 2021", "Notes on Gradients", "Ana Silva", ABSTRACT]);
    w("invoice.pdf", &["Invoice 2021-114", "Amount due: 120.00 EUR", "Payable within 30 days to the account below.", "Thank you for your order"]);
    w("flaky.pdf", &["Journal of Fin Biology 2021", "Retinoic Acid Signalling in Fin Rays", "Ben Okafor", ABSTRACT]);
    w("unsure.pdf", &["UNSURE Journal of Fin Biology 2021", "Scale Patterning by Retinoic Acid", "Ana Silva", ABSTRACT]);
    w("lowp.pdf", &["LOWP Some Document", "Nobody knows what this is about", ABSTRACT]);
    w("matched.pdf", &["Nature 450, 832-837 (2007)", "The molecular architecture of cadherins in native epidermal desmosomes", "Ashraf Al-Amoudi, Daniel Castano-Diez", ABSTRACT]);
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let lib = Library::new(Store::open(data.join("paperca.db")).unwrap(), data);
    lib.set_paper_judge(Arc::new(Judge));
    let llm = Llm::new();
    lib.set_extract_model(llm.clone());
    let lookup = Arc::new(Lookup { calls: AtomicUsize::new(0) });
    lib.set_title_lookup(lookup.clone());
    (tmp, docs, lib, llm, lookup)
}

fn opts(docs: &std::path::Path) -> RunOptions {
    // These tests also cover the (off by default) unsure path.
    RunOptions { scan_roots: vec![docs.to_path_buf()], extract_unsure_min_p: Some(0.4), ..Default::default() }
}

fn work_by_title(lib: &Library, title: &str) -> Option<paperca_core::WorkDetail> {
    let page = lib.list_works(0, 100, paperca_core::WorkSort::TitleAsc, false).unwrap();
    page.items.iter().find(|w| w.title == title).map(|w| lib.get_work(w.id).unwrap())
}

fn unresolved_names(lib: &Library, g: UnresolvedGroup) -> Vec<(String, Option<String>)> {
    lib.list_unresolved(0, 100, Some(g))
        .unwrap()
        .items
        .into_iter()
        .map(|u| (u.path.rsplit(std::path::is_separator).next().unwrap().to_string(), u.decided_by))
        .collect()
}

#[tokio::test]
async fn extract_stage_creates_grounded_works_and_records_every_outcome() {
    let (_tmp, docs, lib, llm, lookup) = setup();
    let stages = Arc::new(Mutex::new(Vec::new()));
    let s2 = stages.clone();
    let r = lib.run_pipeline(opts(&docs), move |p| s2.lock().unwrap().push(p.stage.as_str()), || {}).await.unwrap();
    let st = stages.lock().unwrap().clone();
    let pos = |s: &str| st.iter().position(|x| *x == s).unwrap();
    assert!(pos("classify") < pos("extract") && pos("extract") < pos("index"), "{st:?}");
    assert_eq!(
        (r.extracted, r.extract_by_title, r.extract_rejected, r.extract_not_paper, r.extract_failed),
        (5, 1, 1, 1, 0),
        "{r:?}"
    );
    assert_eq!(r.stage_secs.iter().filter(|(s, _)| s == "extract").count(), 1);

    // grounded: every field kept, provenance llm, verified, searchable
    let g = work_by_title(&lib, "Zebrafish Fin Regeneration Requires Retinoic Acid").unwrap();
    assert!(g.verified);
    assert_eq!(g.summary.year, Some(2021));
    assert_eq!(g.summary.venue.as_deref(), Some("Journal of Fin Biology"));
    assert_eq!(g.authors.iter().map(|a| a.display.as_str()).collect::<Vec<_>>(), ["Ana Silva", "Ben Okafor"]);
    assert_eq!(g.abstract_text.as_deref(), Some(ABSTRACT));
    assert!(g.provenance.iter().all(|p| p.source == "llm"), "{:?}", g.provenance);
    assert!(g.provenance.iter().any(|p| p.field == "abstract"));
    assert_eq!(g.files.len(), 1);
    let hits = lib.search("zebrafish regeneration", None, None, 0, 10).unwrap();
    assert_eq!(hits.items.first().map(|h| h.work.id), Some(g.summary.id));

    // paraphrased abstract dropped, the rest kept
    let p = work_by_title(&lib, "Morphogen Gradients Pattern the Early Embryo").unwrap();
    assert!(p.abstract_text.is_none());
    assert!(!p.provenance.iter().any(|x| x.field == "abstract"));

    // a bad reply is asked again once
    assert!(work_by_title(&lib, "Retinoic Acid Signalling in Fin Rays").is_some());
    assert_eq!(llm.calls("flaky.pdf"), 2);

    // unsure with p >= 0.4 is read and becomes a work; p 0.2 is never sent
    assert!(work_by_title(&lib, "Scale Patterning by Retinoic Acid").is_some());
    assert_eq!(llm.calls("lowp.pdf"), 0);

    // matched by title: the external record, provenance *_title
    let m = work_by_title(&lib, "The molecular architecture of cadherins in native epidermal desmosomes").unwrap();
    assert_eq!(m.summary.doi.as_deref(), Some("10.1038/nature05994"));
    assert_eq!(m.authors[0].orcid.as_deref(), Some("0000-0002-3349-1948"));
    assert!(m.provenance.iter().any(|p| p.field == "title" && p.source == "crossref_title"));
    // the LLM fills only what the record lacks (keywords, language)
    assert!(m.provenance.iter().any(|p| p.field == "language" && p.source == "llm"));
    assert!(!m.provenance.iter().any(|p| p.field == "year" && p.source == "llm"));
    // every Latin-script title that grounded was searched (5 works + none for rejected/not_paper)
    assert_eq!(lookup.calls.load(Ordering::SeqCst), 5);

    // the ungrounded title made no work and stays a likely paper; the invoice is not a paper by llm
    assert!(work_by_title(&lib, "A Unified Theory of Fin Growth in Teleost Fishes").is_none());
    assert_eq!(unresolved_names(&lib, UnresolvedGroup::Likely), [("invented.pdf".to_string(), Some("head".to_string()))]);
    assert_eq!(unresolved_names(&lib, UnresolvedGroup::NotPaper), [("invoice.pdf".to_string(), Some("llm".to_string()))]);
    assert_eq!(unresolved_names(&lib, UnresolvedGroup::Unsure), [("lowp.pdf".to_string(), Some("head".to_string()))]);
    let inv = lib.list_unresolved(0, 10, Some(UnresolvedGroup::NotPaper)).unwrap().items.remove(0);
    assert_eq!((inv.label.as_deref(), inv.doc_type.as_deref()), (Some("not_paper"), Some("not_scholarly")));
    assert_eq!(inv.p_paper, Some(paperca_core::LLM_NOT_PAPER_P));

    // the prompt carries the file name and the first page's text
    assert!(llm.prompts.lock().unwrap().iter().any(|p| p.contains("grounded.pdf") && p.contains("Ana Silva, Ben Okafor")));

    // same version: nothing is read again
    let before = llm.total();
    let r2 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r2.extracted, r2.extract_rejected, r2.extract_not_paper), (0, 0, 0));
    assert_eq!(llm.total(), before);

    // a new model version re-reads only the blobs still without a work
    *llm.id.lock().unwrap() = Some("test/pro".into());
    let r3 = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r3.extracted, r3.extract_rejected, r3.extract_not_paper), (0, 1, 1));
    assert_eq!(llm.calls("invented.pdf"), 2);
    assert_eq!(llm.calls("invoice.pdf"), 2);
    assert_eq!(llm.calls("grounded.pdf"), 1);
}

#[tokio::test]
async fn an_unavailable_model_stores_nothing_and_is_retried() {
    let (_tmp, docs, lib, llm, _) = setup();
    llm.down.store(true, Ordering::SeqCst);
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.extracted, r.extract_failed), (0, 7));
    assert_eq!(lib.stats().unwrap().papers, 0);
    assert!(unresolved_names(&lib, UnresolvedGroup::NotPaper).is_empty());
    assert_eq!(llm.calls("flaky.pdf"), 1, "a transport failure is not retried within the run");
    llm.down.store(false, Ordering::SeqCst);
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.extracted, r.extract_failed), (5, 0));
}

#[tokio::test]
async fn without_a_usable_bulk_model_the_stage_is_skipped() {
    let (_tmp, docs, lib, llm, _) = setup();
    *llm.id.lock().unwrap() = None;
    let r = lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!((r.extracted, r.extract_failed, r.extract_rejected), (0, 0, 0));
    assert_eq!(llm.total(), 0);
    assert!(lib.extract_version().is_none());

    // a library with no extract model at all
    let tmp = tempfile::tempdir().unwrap();
    let plain = Library::new(Store::open(tmp.path().join("db")).unwrap(), tmp.path().to_path_buf());
    let r = plain.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    assert_eq!(r.extracted, 0);
}

#[tokio::test]
async fn dry_run_writes_nothing_and_limit_caps_the_batch() {
    let (_tmp, docs, lib, llm, _) = setup();
    // classify only: run the pipeline with the model switched off, then extract by hand
    *llm.id.lock().unwrap() = None;
    lib.run_pipeline(opts(&docs), |_| {}, || {}).await.unwrap();
    *llm.id.lock().unwrap() = Some("test/flash".into());

    let x = lib.run_extract(ExtractOptions { dry_run: true, unsure_min_p: Some(0.4), ..Default::default() }, |_| {}).await.unwrap();
    assert!(x.dry_run);
    assert_eq!((x.candidates, x.accepted, x.rejected, x.not_paper), (7, 5, 1, 1));
    let g = x.items.iter().find(|i| i.path.ends_with("grounded.pdf")).unwrap();
    assert_eq!((g.outcome.as_str(), g.via.as_deref(), g.has_abstract), ("accepted", Some("llm"), true));
    let bad = x.items.iter().find(|i| i.path.ends_with("invented.pdf")).unwrap();
    assert!(bad.reason.as_deref().unwrap().contains("title not found"));
    assert_eq!(lib.stats().unwrap().papers, 0, "a dry run creates no work");
    assert!(unresolved_names(&lib, UnresolvedGroup::NotPaper).is_empty());

    let x = lib.run_extract(ExtractOptions { limit: Some(2), unsure_min_p: Some(0.4), ..Default::default() }, |_| {}).await.unwrap();
    assert_eq!(x.items.len(), 2);
    let x = lib.run_extract(ExtractOptions { unsure_min_p: Some(0.4), ..Default::default() }, |_| {}).await.unwrap();
    assert_eq!(x.candidates, 5, "the two already read are not read again");
}
