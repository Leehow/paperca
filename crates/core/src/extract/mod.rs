//! Pipeline stage `extract` (DESIGN §6.5 rows 4 and 5): unresolved PDFs that look like papers
//! but have no identifier get their metadata read off the first pages by the `bulk` LLM.
//!
//! Per blob:
//! 1. the file name and the text of the first two pages (at most [`TEXT_CAP_CHARS`]) go to the
//!    model, which answers strict JSON ([`answer`]); an unusable reply is asked once more;
//! 2. "not a scholarly work" (or supplementary material) is recorded as the LLM's verdict:
//!    the unresolved list shows it as not a paper, `decided_by = "llm"`;
//! 3. otherwise the answer is grounded in the text ([`ground`]): a title that is not printed
//!    rejects the extraction; an abstract that is not a verbatim excerpt, names and keywords
//!    that are not printed, and implausible years are dropped;
//! 4. a title in Latin script (the title, or the printed English title) is looked up in
//!    OpenAlex / Crossref; a record with the same title, year and first author becomes the
//!    work (provenance `openalex_title` / `crossref_title`), filled up with the LLM's fields;
//! 5. else the work is made from the grounded LLM fields (provenance `llm`).
//!
//! Outcomes are stored per blob with the version `<prompt version>/<provider>/<model>` and are
//! redone only when it changes (and only for blobs that still have no work). A model that is
//! unavailable, a reply that is unusable twice, or a failed title search stores nothing: the
//! blob is retried at the next run. Without a usable bulk model the stage is skipped.

pub mod answer;
pub mod ground;
mod name;

pub use answer::{Answer, PROMPT_VERSION};
pub use ground::{ABSTRACT_GROUNDED, NAME_GROUNDED, TITLE_GROUNDED};

use crate::gateway::Gateway;
use crate::library::Library;
use crate::pipeline::{
    Report, Reporter, RunGuard, RunOptions, Stage, cached_pages, extract_and_cache_capped, front_path, head_path, truncate_chars,
};
use crate::{Error, Result};
use futures::StreamExt;
use futures::future::BoxFuture;
use paperca_llm::{ChatEvent, ChatRequest};
use paperca_meta::{FieldSource, MetaConfig, Resolver, TitleMatch, TitleQuery, WorkMeta};
use paperca_store::{ExtractOutcome, ExtractRecord, ExtractTask, Role};
use serde::Serialize;
use std::time::Duration;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Blobs the classify stage left `unsure` from their first page are read too when `p_paper` is at
/// least this. On for all of them (DESIGN §17 decisions 4 and 13, changed 2026-10-28 by the
/// user): the small local judge often splits evenly between two answers on plain papers, and a
/// file left unsure was never looked at again. The user accepted that an unsure private file
/// (a report, a draft) then sends its first two pages to the `bulk` model.
pub const UNSURE_MIN_P: Option<f64> = Some(0.0);
/// Pages of text sent to the model.
pub const TEXT_PAGES: usize = 2;
/// Cap on a book's front matter sent to the model.
pub const BOOK_TEXT_CAP_CHARS: usize = 12_000;
/// Cap on the text sent to the model, in characters.
pub const TEXT_CAP_CHARS: usize = 6000;
/// Less text than this is not worth a model call (rejected as "no readable text").
pub const MIN_TEXT_CHARS: usize = 80;
/// `p_paper` shown in the unresolved list when the LLM said "not a paper".
pub const LLM_NOT_PAPER_P: f64 = 0.05;
/// `llm_calls.purpose` of every extraction call.
pub const PURPOSE: &str = "extract_meta";
/// Concurrent extractions (model calls) by default.
pub const DEFAULT_CONCURRENCY: usize = 4;

/// One non-streaming-looking completion: the model's reply text. Implementations must not send
/// sampling parameters (the `paperca-llm` client never does).
pub trait ExtractModel: Send + Sync {
    /// `provider/model` of the model that would answer; `None` when none is usable (no bulk
    /// role chosen, or its key is missing): the stage is then skipped.
    fn model_id(&self) -> Option<String>;
    fn complete<'a>(&'a self, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>>;
    /// The same, recorded under another `llm_calls.purpose` (paper cards, topic names, …).
    fn complete_for<'a>(&'a self, _purpose: &'static str, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
        self.complete(req)
    }
}

/// The app's `bulk` role model through the shared gateway (the same path as
/// `Core::chat_request`), each call recorded in `llm_calls` with purpose [`PURPOSE`].
pub(crate) struct BulkModel {
    gw: Arc<Gateway>,
}

impl BulkModel {
    pub(crate) fn new(gw: Arc<Gateway>) -> Self {
        BulkModel { gw }
    }
}

impl ExtractModel for BulkModel {
    fn model_id(&self) -> Option<String> {
        self.gw.usable_choice(Role::Bulk).map(|c| format!("{}/{}", c.provider_id, c.model))
    }

    fn complete<'a>(&'a self, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
        self.complete_for(PURPOSE, req)
    }

    fn complete_for<'a>(&'a self, purpose: &'static str, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
        Box::pin(async move {
            let mut text = String::new();
            self.gw
                .chat_request(Role::Bulk, purpose, req, |ev| {
                    if let ChatEvent::TextDelta(t) = ev {
                        text.push_str(t);
                    }
                    ControlFlow::Continue(())
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(text)
        })
    }
}

/// One background model call may take this long at most, however the provider behaves (a
/// stream that keeps trickling tokens never trips the stall timeout of `paperca-llm`).
pub(crate) const BULK_CALL_LIMIT: Duration = Duration::from_secs(600);

/// A background model call bound to the run: it fails after [`BULK_CALL_LIMIT`], and at once
/// when the run is cancelled. A failed call is never recorded as an answer, so the item is
/// simply tried again by the next run.
struct RunBound {
    inner: Arc<dyn ExtractModel>,
    shared: Arc<crate::library::Shared>,
}

impl ExtractModel for RunBound {
    fn model_id(&self) -> Option<String> {
        self.inner.model_id()
    }

    fn complete<'a>(&'a self, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
        self.bounded(self.inner.complete(req))
    }

    fn complete_for<'a>(&'a self, purpose: &'static str, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
        self.bounded(self.inner.complete_for(purpose, req))
    }
}

impl RunBound {
    fn bounded<'a>(
        &'a self,
        call: BoxFuture<'a, std::result::Result<String, String>>,
    ) -> BoxFuture<'a, std::result::Result<String, String>> {
        Box::pin(async move {
            tokio::select! {
                r = tokio::time::timeout(BULK_CALL_LIMIT, call) => {
                    r.unwrap_or_else(|_| Err(format!("no answer within {} min", BULK_CALL_LIMIT.as_secs() / 60)))
                }
                () = crate::pipeline::wait_cancelled(&self.shared) => Err("cancelled".into()),
            }
        })
    }
}

/// Looks a work up by title. The real one is the metadata `Resolver`; tests plug in a fake so
/// no network is touched.
pub trait TitleLookup: Send + Sync {
    fn by_title<'a>(&'a self, q: &'a TitleQuery) -> BoxFuture<'a, paperca_meta::Result<Option<TitleMatch>>>;
}

impl TitleLookup for Resolver {
    fn by_title<'a>(&'a self, q: &'a TitleQuery) -> BoxFuture<'a, paperca_meta::Result<Option<TitleMatch>>> {
        Box::pin(self.resolve_by_title(q))
    }
}

/// Pluggable collaborators of the stage, shared by every clone of a [`Library`].
#[derive(Clone, Default)]
pub(crate) struct ExtractDeps {
    pub(crate) model: Option<Arc<dyn ExtractModel>>,
    /// None: the real resolver, created per run.
    pub(crate) lookup: Option<Arc<dyn TitleLookup>>,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    /// Read at most this many candidates (likeliest papers first).
    pub limit: Option<usize>,
    /// Ask the model and the title search, but write nothing.
    pub dry_run: bool,
    pub concurrency: usize,
    pub mailto: Option<String>,
    /// Also read first-page `unsure` blobs at least this likely (default `UNSURE_MIN_P`: off).
    pub unsure_min_p: Option<f64>,
    /// First forget the works read from the model alone at an older extractor version (and not
    /// touched by the user), so their files are read again with the current one.
    pub reread_model_works: bool,
    /// Read this blob only (a user verdict). `None` reads the whole queue.
    pub only_sha: Option<String>,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        ExtractOptions {
            limit: None,
            dry_run: false,
            concurrency: DEFAULT_CONCURRENCY,
            mailto: None,
            unsure_min_p: UNSURE_MIN_P,
            reread_model_works: false,
            only_sha: None,
        }
    }
}

/// What extraction decided (or would decide, in a dry run) for one blob.
#[derive(Debug, Clone, Serialize)]
pub struct ExtractItem {
    pub sha256: String,
    pub path: String,
    /// `accepted` | `rejected` | `not_paper` | `failed`
    pub outcome: String,
    /// For `accepted`: `llm` | `openalex_title` | `crossref_title`.
    pub via: Option<String>,
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    pub has_abstract: bool,
    pub doc_type: Option<String>,
    /// The work's title was found in the PDF text.
    pub verified: bool,
    /// Why rejected / failed; values dropped by grounding.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ExtractReport {
    /// `None`: no usable bulk model, nothing was done.
    pub version: Option<String>,
    pub candidates: usize,
    /// Model-only works forgotten first to be read again (`reread_model_works`).
    pub released: usize,
    pub accepted: usize,
    /// Of `accepted`: matched to an OpenAlex / Crossref record by title.
    pub by_title: usize,
    pub rejected: usize,
    pub not_paper: usize,
    /// Model unavailable, unusable reply or title search failed; retried next run.
    pub failed: usize,
    pub cancelled: bool,
    pub dry_run: bool,
    pub items: Vec<ExtractItem>,
}

enum Decision {
    Accept {
        meta: WorkMeta,
        prov: Vec<FieldSource>,
        verified: bool,
        via: String,
        published_version_doi: Option<String>,
        answer: Answer,
        dropped: Vec<String>,
    },
    Reject {
        reason: String,
        answer: Option<Answer>,
    },
    NotPaper {
        answer: Answer,
    },
    Failed(String),
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Text of the first pages: the per-page cache, else extracted from a present file (and
/// cached), else the inspect stage's head text. A book's is its front matter (stage `front`:
/// the title and copyright pages come after the first two). Blocking.
fn first_pages_text(parsed: &Path, task: &ExtractTask) -> String {
    if task.book
        && let Ok(mut front) = std::fs::read_to_string(front_path(parsed, &task.sha256))
        && !front.trim().is_empty()
    {
        truncate_chars(&mut front, BOOK_TEXT_CAP_CHARS);
        return front;
    }
    let pages = cached_pages(parsed, &task.sha256).filter(|p| !p.is_empty()).or_else(|| {
        task.files
            .iter()
            .find_map(|(p, _)| extract_and_cache_capped(parsed, &task.sha256, Path::new(p), TEXT_PAGES).ok())
    });
    let mut out = pages
        .map(|p| p.into_iter().take(TEXT_PAGES).map(|(_, t)| t).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    if out.trim().is_empty() {
        out = std::fs::read_to_string(head_path(parsed, &task.sha256)).unwrap_or_default();
    }
    truncate_chars(&mut out, TEXT_CAP_CHARS);
    out
}

/// Fill fields the external record lacks from the grounded LLM answer (row 4 before row 5).
fn fill_from_llm(meta: &mut WorkMeta, prov: &mut Vec<FieldSource>, llm: WorkMeta, llm_prov: Vec<FieldSource>) {
    let mut take = |field: &str, missing: bool| {
        if missing && let Some(p) = llm_prov.iter().find(|p| p.field == field) {
            prov.push(p.clone());
            true
        } else {
            false
        }
    };
    if take("authors", meta.authors.is_empty()) {
        meta.authors = llm.authors;
    }
    if take("year", meta.year.is_none()) {
        meta.year = llm.year;
    }
    if take("venue", meta.venue.is_none()) {
        meta.venue = llm.venue;
    }
    if take("abstract", meta.abstract_text.is_none()) {
        meta.abstract_text = llm.abstract_text;
    }
    if take("keywords", meta.keywords.is_empty()) {
        meta.keywords = llm.keywords;
    }
    if take("isbns", meta.isbns.is_empty()) {
        meta.isbns = llm.isbns;
    }
    if take("publisher", meta.publisher.is_none()) {
        meta.publisher = llm.publisher;
    }
    if take("series", meta.series.is_none()) {
        meta.series = llm.series;
    }
    if take("language", meta.language.is_none()) {
        meta.language = llm.language;
    }
}

async fn decide(
    model: &dyn ExtractModel,
    lookup: &dyn TitleLookup,
    file_name: &str,
    text: &str,
    this_year: i32,
) -> Decision {
    if text.trim().chars().count() < MIN_TEXT_CHARS {
        return Decision::Reject { reason: "no readable text".into(), answer: None };
    }
    let req = answer::request(file_name, text);
    let mut parsed = Err(String::new());
    for _ in 0..2 {
        match model.complete(&req).await {
            Err(e) => return Decision::Failed(format!("model: {e}")),
            Ok(reply) => {
                parsed = answer::parse(&reply);
                if parsed.is_ok() {
                    break;
                }
            }
        }
    }
    let a = match parsed {
        Ok(a) => a,
        Err(e) => return Decision::Failed(format!("unusable answer after one retry: {e}")),
    };
    if !a.is_work() {
        return Decision::NotPaper { answer: a };
    }
    let g = match ground::ground(&a, text, this_year) {
        Ok(g) => g,
        Err(reason) => return Decision::Reject { reason, answer: Some(a) },
    };
    let (llm_meta, llm_prov) = ground::to_work(&g);

    // Row 4: a Latin-script title can be looked up.
    let latin = if ground::is_latin_script(&g.title) {
        Some(g.title.clone())
    } else {
        g.title_en.clone().filter(|t| ground::is_latin_script(t))
    };
    if let Some(title) = latin {
        let q = TitleQuery { title, first_author: g.authors.first().cloned(), year: g.year, text: text.to_string() };
        match lookup.by_title(&q).await {
            Err(e) => return Decision::Failed(format!("title search: {e}")),
            Ok(Some(m)) => {
                let r = m.resolved;
                let (mut meta, mut prov) = (r.meta, r.provenance);
                fill_from_llm(&mut meta, &mut prov, llm_meta, llm_prov);
                return Decision::Accept {
                    meta,
                    prov,
                    verified: r.verified,
                    via: m.source.provenance().to_string(),
                    published_version_doi: r.published_version_doi,
                    answer: a,
                    dropped: g.dropped,
                };
            }
            Ok(None) => {}
        }
    }
    // Row 5: the grounded LLM fields; the title is printed in the PDF, so it is verified.
    Decision::Accept {
        meta: llm_meta,
        prov: llm_prov,
        verified: true,
        via: "llm".into(),
        published_version_doi: None,
        answer: a,
        dropped: g.dropped,
    }
}

fn answer_json(answer: Option<&Answer>, dropped: &[String]) -> Option<String> {
    let a = answer?;
    serde_json::to_string(&serde_json::json!({ "answer": a, "dropped": dropped })).ok()
}

fn item_of(task: &ExtractTask, d: &Decision) -> ExtractItem {
    let mut it = ExtractItem {
        sha256: task.sha256.clone(),
        path: task.files.first().map(|f| f.0.clone()).unwrap_or_default(),
        outcome: String::new(),
        via: None,
        title: None,
        authors: vec![],
        year: None,
        venue: None,
        doi: None,
        has_abstract: false,
        doc_type: None,
        verified: false,
        reason: None,
    };
    match d {
        Decision::Accept { meta, verified, via, answer, dropped, .. } => {
            it.outcome = "accepted".into();
            it.via = Some(via.clone());
            it.title = meta.title.clone();
            it.authors = meta.authors.iter().map(|a| a.display_name()).collect();
            it.year = meta.year;
            it.venue = meta.venue.clone();
            it.doi = meta.doi.clone();
            it.has_abstract = meta.abstract_text.is_some();
            it.doc_type = Some(answer.doc_type.clone());
            it.verified = *verified;
            it.reason = (!dropped.is_empty()).then(|| format!("dropped: {}", dropped.join("; ")));
        }
        Decision::Reject { reason, answer } => {
            it.outcome = "rejected".into();
            it.title = answer.as_ref().and_then(|a| a.title.clone());
            it.doc_type = answer.as_ref().map(|a| a.doc_type.clone());
            it.reason = Some(reason.clone());
        }
        Decision::NotPaper { answer } => {
            it.outcome = "not_paper".into();
            it.title = answer.title.clone();
            it.doc_type = Some(answer.doc_type.clone());
        }
        Decision::Failed(e) => {
            it.outcome = "failed".into();
            it.reason = Some(e.clone());
        }
    }
    it
}

impl Library {
    /// The model the extract stage uses (the app installs the `bulk` role model).
    pub fn set_extract_model(&self, model: Arc<dyn ExtractModel>) {
        if let Ok(mut d) = self.shared.extract.lock() {
            d.model = Some(model);
        }
    }

    /// Replace the OpenAlex / Crossref title search (tests).
    pub fn set_title_lookup(&self, lookup: Arc<dyn TitleLookup>) {
        if let Ok(mut d) = self.shared.extract.lock() {
            d.lookup = Some(lookup);
        }
    }

    /// The stage collaborators. The model comes wrapped in [`RunBound`]: every background
    /// model call (extraction, names, fields, cards, topics) gets there through here.
    pub(crate) fn extract_deps(&self) -> ExtractDeps {
        let mut d = self.shared.extract.lock().map(|d| d.clone()).unwrap_or_default();
        d.model = d.model.map(|inner| Arc::new(RunBound { inner, shared: self.shared.clone() }) as Arc<dyn ExtractModel>);
        d
    }

    /// `<prompt version>/<provider>/<model>`, or `None` when no bulk model is usable.
    pub fn extract_version(&self) -> Option<String> {
        let id = self.extract_deps().model?.model_id()?;
        Some(format!("{PROMPT_VERSION}/{id}"))
    }

    /// Run only the extract stage (CLI `paperca extract`). Errors if a scan is running.
    /// Forget the untouched model-only works read at another extractor version (see
    /// `Pipeline::release_model_works`) and drop them from the search index. Returns how many.
    pub(crate) fn release_model_works(&self, version: &str) -> Result<usize> {
        let gone = self.store.pipeline().release_model_works(version)?;
        if !gone.is_empty() {
            let index = self.index()?;
            let mut w = index.writer()?;
            for id in &gone {
                w.delete(*id)?;
            }
            w.commit()?;
        }
        Ok(gone.len())
    }

    pub async fn run_extract(
        &self,
        opts: ExtractOptions,
        on_progress: impl Fn(crate::Progress) + Send + Sync + 'static,
    ) -> Result<ExtractReport> {
        if self.shared.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(Error::Msg("a scan is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = RunGuard(self.shared.clone());
        let rep = Reporter::new(self.shared.clone(), on_progress, || {});
        let r = self.extract_pass(&opts, &rep).await?;
        rep.progress(Stage::Done, 1, 1, None);
        Ok(r)
    }

    pub(crate) async fn stage_extract(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let o = ExtractOptions {
            concurrency: opts.extract_concurrency,
            mailto: opts.mailto.clone(),
            unsure_min_p: opts.extract_unsure_min_p,
            only_sha: opts.only_sha.clone(),
            ..Default::default()
        };
        let x = self.extract_pass(&o, rep).await?;
        r.extracted += x.accepted;
        r.extract_by_title += x.by_title;
        r.extract_rejected += x.rejected;
        r.extract_not_paper += x.not_paper;
        r.extract_failed += x.failed;
        Ok(())
    }

    async fn extract_pass(&self, opts: &ExtractOptions, rep: &Reporter) -> Result<ExtractReport> {
        let mut out = ExtractReport { dry_run: opts.dry_run, ..Default::default() };
        let deps = self.extract_deps();
        let (Some(model), Some(version)) = (deps.model.clone(), self.extract_version()) else {
            return Ok(out);
        };
        out.version = Some(version.clone());
        if !opts.dry_run && opts.only_sha.is_none() && opts.limit.is_none() {
            let id = model.model_id().unwrap_or_default();
            self.name_pass(model.as_ref(), &id, rep, &mut out).await?;
        }
        if opts.reread_model_works && !opts.dry_run {
            out.released = self.release_model_works(&version)?;
        }
        let mut tasks = self.store.pipeline().extract_queue(&version, opts.unsure_min_p)?;
        if let Some(sha) = &opts.only_sha {
            tasks.retain(|t| &t.sha256 == sha);
        }
        if let Some(n) = opts.limit {
            tasks.truncate(n);
        }
        let total = tasks.len();
        out.candidates = total;
        rep.progress(Stage::Extract, 0, total, None);
        if tasks.is_empty() {
            return Ok(out);
        }
        let lookup: Arc<dyn TitleLookup> = match deps.lookup {
            Some(l) => l,
            None => {
                let dir = self.meta_cache_dir();
                std::fs::create_dir_all(&dir).map_err(|e| Error::Msg(e.to_string()))?;
                Arc::new(Resolver::new(MetaConfig::new(&dir).with_mailto(opts.mailto.clone()))?)
            }
        };
        let parsed = Arc::new(self.parsed_dir());
        let this_year = ground::current_year();
        let shared = self.shared.clone();
        let mut stream = futures::stream::iter(tasks)
            .map(|t| {
                let (model, lookup, parsed, shared) = (model.clone(), lookup.clone(), parsed.clone(), shared.clone());
                async move {
                    if shared.cancel.load(Ordering::SeqCst) {
                        return (t, None);
                    }
                    let t2 = t.clone();
                    let text = tokio::task::spawn_blocking(move || first_pages_text(&parsed, &t2))
                        .await
                        .unwrap_or_default();
                    let name = file_name(t.files.first().map(|f| f.0.as_str()).unwrap_or(""));
                    let d = decide(&*model, &*lookup, &name, &text, this_year).await;
                    (t, Some(d))
                }
            })
            .buffer_unordered(opts.concurrency.max(1));

        let (mut done, mut batch) = (0usize, 0usize);
        while let Some((task, d)) = stream.next().await {
            let Some(d) = d else { continue };
            let item = item_of(&task, &d);
            match item.outcome.as_str() {
                "accepted" => {
                    out.accepted += 1;
                    out.by_title += (item.via.as_deref() != Some("llm")) as usize;
                    batch += 1;
                }
                "rejected" => out.rejected += 1,
                "not_paper" => out.not_paper += 1,
                _ => {
                    tracing::warn!("extract {}: {}", task.sha256, item.reason.as_deref().unwrap_or(""));
                    out.failed += 1;
                }
            }
            if !opts.dry_run {
                self.write_decision(&task, &version, d)?;
            }
            out.items.push(item);
            done += 1;
            rep.progress(Stage::Extract, done, total, None);
            if batch >= 10 {
                batch = 0;
                rep.changed();
            }
            if self.cancelled() {
                break;
            }
        }
        drop(stream);
        if batch > 0 {
            rep.changed();
        }
        out.cancelled = self.cancelled();
        Ok(out)
    }

    fn write_decision(&self, task: &ExtractTask, version: &str, d: Decision) -> Result<()> {
        let pl = self.store.pipeline();
        let rec = |outcome, reason: Option<String>, doc_type: Option<String>, json: Option<String>| ExtractRecord {
            version: version.to_string(),
            outcome,
            reason,
            doc_type,
            p_paper: (outcome == ExtractOutcome::NotPaper).then_some(LLM_NOT_PAPER_P),
            answer_json: json,
            verified: false,
        };
        match d {
            Decision::Accept { mut meta, mut prov, verified, via, published_version_doi, answer, mut dropped } => {
                let works = self.store.works();
                // A printed DOI that already names another work would merge this PDF into it on
                // the strength of the LLM alone: keep the DOI off instead.
                if via == "llm"
                    && let Some(doi) = meta.doi.clone()
                    && works.find_by_doi(&doi)?.is_some()
                {
                    meta.doi = None;
                    prov.retain(|p| p.field != "doi");
                    dropped.push(format!("doi {doi} belongs to another work"));
                }
                // Another copy of the same document read earlier (same printed title, also only
                // from the model): one work, the copies as its files; fill what that one lacked.
                let same = if via == "llm" { works.find_model_work_by_title(meta.title.as_deref().unwrap_or(""))? } else { None };
                let id = match same {
                    Some(id) => {
                        works.fill_missing(id, &meta, &prov)?;
                        dropped.push(format!("same title as work {id}: added as another copy"));
                        id
                    }
                    None => works.upsert_resolved(&meta, &prov)?,
                };
                works.link_blob(&task.sha256, id, None)?;
                if let Some(doi) = &published_version_doi {
                    works.set_published_version_doi(id, doi)?;
                }
                let json = answer_json(Some(&answer), &dropped);
                pl.set_extraction(
                    &task.sha256,
                    &ExtractRecord { verified, ..rec(ExtractOutcome::Accepted, Some(via), Some(answer.doc_type), json) },
                )?;
            }
            Decision::Reject { reason, answer } => {
                let json = answer_json(answer.as_ref(), &[]);
                pl.set_extraction(&task.sha256, &rec(ExtractOutcome::Rejected, Some(reason), None, json))?;
            }
            Decision::NotPaper { answer } => {
                let json = answer_json(Some(&answer), &[]);
                let doc = Some(answer.doc_type.clone());
                pl.set_extraction(&task.sha256, &rec(ExtractOutcome::NotPaper, Some("llm".into()), doc, json))?;
            }
            Decision::Failed(_) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paperca_meta::Author;

    /// A provider that never answers.
    struct Silent;

    impl ExtractModel for Silent {
        fn model_id(&self) -> Option<String> {
            Some("test/silent".into())
        }
        fn complete<'a>(&'a self, _req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
            Box::pin(futures::future::pending())
        }
    }

    #[tokio::test]
    async fn cancel_ends_a_model_call_that_is_still_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(paperca_store::Store::open_in_memory().unwrap(), dir.path().into());
        lib.set_extract_model(Arc::new(Silent));
        lib.shared.running.store(true, Ordering::SeqCst);
        let model = lib.extract_deps().model.unwrap();
        let req = ChatRequest::new(vec![paperca_llm::Message::User("hi".into())]);
        let canceller = lib.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            canceller.cancel_run();
        });
        let r = tokio::time::timeout(Duration::from_secs(5), model.complete(&req)).await;
        assert_eq!(r.expect("the call returned after cancel"), Err("cancelled".to_string()));
    }

    #[tokio::test]
    async fn a_call_started_after_cancel_returns_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(paperca_store::Store::open_in_memory().unwrap(), dir.path().into());
        lib.set_extract_model(Arc::new(Silent));
        lib.shared.running.store(true, Ordering::SeqCst);
        lib.cancel_run();
        let model = lib.extract_deps().model.unwrap();
        let req = ChatRequest::new(vec![paperca_llm::Message::User("hi".into())]);
        let r = tokio::time::timeout(Duration::from_secs(5), model.complete(&req)).await;
        assert_eq!(r.expect("no wait"), Err("cancelled".to_string()));
    }

    #[test]
    fn external_record_is_filled_up_from_the_llm_only_where_missing() {
        let mut meta = WorkMeta {
            title: Some("T".into()),
            authors: vec![Author { family: Some("Doe".into()), given: None, orcid: Some("0000".into()) }],
            year: Some(2020),
            ..Default::default()
        };
        let mut prov = vec![FieldSource { field: "title".into(), source: "openalex_title".into(), confidence: 0.85 }];
        let llm = WorkMeta {
            title: Some("T".into()),
            authors: vec![Author { family: Some("Doe".into()), ..Default::default() }],
            year: Some(2019),
            abstract_text: Some("A".into()),
            keywords: vec!["k".into()],
            ..Default::default()
        };
        let p = |f: &str| FieldSource { field: f.into(), source: "llm".into(), confidence: 0.7 };
        fill_from_llm(&mut meta, &mut prov, llm, vec![p("title"), p("authors"), p("year"), p("abstract"), p("keywords")]);
        assert_eq!(meta.year, Some(2020));
        assert_eq!(meta.authors[0].orcid.as_deref(), Some("0000"));
        assert_eq!(meta.abstract_text.as_deref(), Some("A"));
        assert_eq!(meta.keywords, ["k"]);
        let llm_fields: Vec<&str> = prov.iter().filter(|p| p.source == "llm").map(|p| p.field.as_str()).collect();
        assert_eq!(llm_fields, ["abstract", "keywords"]);
    }
}
