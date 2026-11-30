//! The ingestion pipeline (DESIGN §6, §12): discover, hash, inspect, resolve metadata,
//! extract full text and index. Resumable (each stage selects only unfinished work from the
//! database), idempotent, cancellable between items, and tolerant of per-file failures.

use crate::library::{K_BLOCKED_FOLDERS, K_LAST_SCAN_AT, Library, Shared};
use crate::{Error, Result, home_dir, now_ms};
use futures::StreamExt;
use paperca_index::{IndexError, WorkDoc};
use paperca_meta::{MetaConfig, MetaInput, Resolution, Resolver};
use paperca_pdf::{InspectOptions, TextQuality};
use paperca_scan::{ExcludeRules, blocked_protected_folders, discover_walking, discover_with_stats, hash_many};
use paperca_store::{Change, FileRole, FoundFileRow, InspectRecord, MetaOutcome};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Settings key: the `paperca_meta::TITLE_MATCH_VERSION` the metadata stage last ran with.
const MATCHER_KEY: &str = "pipeline.title_match_version";

/// Stage names on the wire (`pipeline-progress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Discover,
    Hash,
    Inspect,
    /// T1 OCR of first pages without a usable text layer.
    Ocr,
    /// Front matter (title page, copyright page) of long documents: books.
    Front,
    Metadata,
    /// Local "is this a paper?" judgment of what metadata could not resolve.
    Classify,
    /// LLM metadata extraction for unresolved papers without an identifier.
    Extract,
    Index,
    /// Semantic vectors (work and page embeddings).
    Embed,
    /// The knowledge graph: cites / similar edges, paper cards, concepts, topics.
    Graph,
    /// Discipline and sub-field of each work (bulk model, closed discipline list).
    Fields,
    Done,
    Error,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Discover => "discover",
            Stage::Hash => "hash",
            Stage::Inspect => "inspect",
            Stage::Ocr => "ocr",
            Stage::Front => "front",
            Stage::Metadata => "metadata",
            Stage::Classify => "classify",
            Stage::Extract => "extract",
            Stage::Index => "index",
            Stage::Embed => "embed",
            Stage::Graph => "graph",
            Stage::Fields => "fields",
            Stage::Done => "done",
            Stage::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Empty: the configured scan roots, else `$HOME`.
    pub scan_roots: Vec<PathBuf>,
    pub hash_threads: usize,
    pub inspect_threads: usize,
    pub text_threads: usize,
    /// Blobs OCR'd at once by stage `ocr` (pages are further capped process-wide, see
    /// `paperca_pdf::ocr::MAX_CONCURRENT_PAGES`).
    pub ocr_threads: usize,
    /// Before the lookups, forget untouched model-only works read by an older extractor, so
    /// their files go through front matter, metadata, classify and extract again.
    pub reread_model_works: bool,
    /// The periodic Downloads check (`Library::check_downloads`): a scan of `~/Downloads`
    /// only, which must not stand in for a full scan (last-scan time, blocked folders).
    pub downloads_check: bool,
    /// Run the stages for this one blob and nothing else (a user verdict). Skips discovery
    /// and does not update the last-scan time. `None` is a normal library run.
    pub only_sha: Option<String>,
    /// Stage `embed`: at most this many works (None: all).
    pub embed_limit: Option<usize>,
    /// Concurrent local-model judgments (the chooser sidecar serves a few slots at once).
    pub classify_threads: usize,
    /// Concurrent metadata lookups (the resolver rate-limits per service on top of this).
    pub resolve_concurrency: usize,
    /// Concurrent LLM extractions (stage `extract`).
    pub extract_concurrency: usize,
    /// See `ExtractOptions::unsure_min_p`; off by default.
    pub extract_unsure_min_p: Option<f64>,
    /// Works per index commit / `library-changed` event.
    pub batch_size: usize,
    /// Cap on indexed full text per work, in chars.
    pub fulltext_cap_chars: usize,
    /// Never set by default: the public API pool is used.
    pub mailto: Option<String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            scan_roots: vec![],
            hash_threads: 3,
            inspect_threads: 3,
            text_threads: 3,
            ocr_threads: 2,
            reread_model_works: false,
            downloads_check: false,
            only_sha: None,
            embed_limit: None,
            classify_threads: 4,
            resolve_concurrency: 8,
            extract_concurrency: crate::extract::DEFAULT_CONCURRENCY,
            extract_unsure_min_p: crate::extract::UNSURE_MIN_P,
            batch_size: 25,
            fulltext_cap_chars: 300_000,
            mailto: None,
        }
    }
}

/// What one run did. Counts are for this run only.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub cancelled: bool,
    pub roots: Vec<String>,
    /// Privacy-protected folders (Desktop/Documents/Downloads) this app may not read yet.
    pub blocked_folders: Vec<String>,
    pub pdfs_found: usize,
    pub excluded_by_rule: usize,
    pub dataless: usize,
    pub new_files: usize,
    pub modified_files: usize,
    pub newly_missing: usize,
    pub hashed: usize,
    pub hash_failed: usize,
    pub inspected: usize,
    pub inspect_failed: usize,
    pub inspect_skipped: usize,
    pub with_identifiers: usize,
    /// Stage `ocr`: blobs whose head text now comes (partly) from OCR.
    pub ocr_text: usize,
    /// OCR read nothing usable on the head pages.
    pub ocr_no_text: usize,
    pub ocr_failed: usize,
    /// Downloads organizer in auto mode: files moved into the library.
    pub organized: usize,
    /// Stage `embed`: vectors stored, tokens billed, inputs that failed (retried next run).
    pub embedded: usize,
    pub embed_tokens: u64,
    pub embed_failed: usize,
    /// Stage `graph`: in-library citation edges, similar edges, new paper cards, concepts
    /// merged into others, research topics.
    pub graph_cites: usize,
    pub graph_similar: usize,
    pub cards: usize,
    pub concepts_merged: usize,
    pub topics: usize,
    /// Stage `fields`: works classified in this run.
    pub fields_labeled: usize,
    /// Model-only works forgotten before the stages to be read again (`reread_model_works`).
    pub released: usize,
    /// Stage `classify`, books: documents judged a book or chapter whose kind was judged.
    pub books_judged: usize,
    /// Of those: scholarly (they become extraction candidates).
    pub books_scholarly: usize,
    /// Stage `front`: long documents whose front matter was read.
    pub front_read: usize,
    /// Of those: new identifiers (ISBN, DOI) found there.
    pub front_new_ids: usize,
    pub front_failed: usize,
    pub resolved: usize,
    pub unresolved: usize,
    pub lookup_failed: usize,
    /// New entries in the metadata response cache = distinct network requests answered.
    pub api_requests: usize,
    /// Unresolved PDFs judged by the classify stage in this run.
    pub classified: usize,
    /// Judgments that failed (model unavailable); retried next run.
    pub classify_failed: usize,
    /// Works created by the extract stage (LLM fields or a title match).
    pub extracted: usize,
    /// Of `extracted`: matched to an OpenAlex / Crossref record by title.
    pub extract_by_title: usize,
    /// Extractions rejected by the grounding checks (no work).
    pub extract_rejected: usize,
    /// PDFs the LLM said are not scholarly works (or are supplementary material).
    pub extract_not_paper: usize,
    /// Extractions that failed (model unavailable, bad JSON twice, title search failed);
    /// retried next run.
    pub extract_failed: usize,
    pub text_extracted: usize,
    pub text_failed: usize,
    pub indexed: usize,
    pub index_rebuilt: bool,
    /// `(stage, seconds)` in execution order.
    pub stage_secs: Vec<(String, f64)>,
    pub total_secs: f64,
}

pub(crate) struct Reporter {
    shared: Arc<Shared>,
    on_progress: Box<dyn Fn(Progress) + Send + Sync>,
    on_changed: Box<dyn Fn() + Send + Sync>,
    last: Mutex<(Instant, Option<Stage>)>,
}

impl Reporter {
    pub(crate) fn new(
        shared: Arc<Shared>,
        on_progress: impl Fn(Progress) + Send + Sync + 'static,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Reporter {
            shared,
            on_progress: Box::new(on_progress),
            on_changed: Box::new(on_changed),
            last: Mutex::new((Instant::now(), None)),
        }
    }

    /// At most ~10 per second, except stage changes and completion. Every report, throttled
    /// or not, becomes the run's [`crate::library::Activity`].
    pub(crate) fn progress(&self, stage: Stage, done: usize, total: usize, message: Option<String>) {
        if let Ok(mut a) = self.shared.activity.lock() {
            *a = Some(crate::library::Activity {
                progress: Progress { stage, done: done as u64, total: total as u64, message: message.clone() },
                updated_at: crate::now_ms(),
            });
        }
        let emit = {
            let Ok(mut g) = self.last.lock() else { return };
            let now = Instant::now();
            let force = g.1 != Some(stage) || done >= total || done == 0;
            if force || now.duration_since(g.0) >= Duration::from_millis(100) {
                *g = (now, Some(stage));
                true
            } else {
                false
            }
        };
        if emit {
            (self.on_progress)(Progress {
                stage,
                done: done as u64,
                total: total as u64,
                message,
            });
        }
    }

    pub(crate) fn changed(&self) {
        (self.on_changed)();
    }
}

/// Resets the one-run flag and the cancel flag when the run ends, however it ends.
pub(crate) struct RunGuard(pub(crate) Arc<Shared>);

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.cancel.store(false, Ordering::SeqCst);
        if let Ok(mut a) = self.0.activity.lock() {
            *a = None;
        }
        self.0.running.store(false, Ordering::SeqCst);
    }
}

/// Resolves once the running run is asked to stop ([`Library::cancel_run`]). Raced against a
/// model call so 「取消」 takes effect while the call is still waiting on the provider.
pub(crate) async fn wait_cancelled(shared: &Shared) {
    loop {
        let woken = shared.cancel_wake.notified();
        tokio::pin!(woken);
        // Register before reading the flag: a cancel in between still wakes us.
        woken.as_mut().enable();
        if shared.cancel.load(Ordering::SeqCst) {
            return;
        }
        woken.await;
    }
}

pub(crate) fn join_err(e: tokio::task::JoinError) -> Error {
    Error::Msg(format!("background task failed: {e}"))
}

/// Run `f` over `items` on `threads` blocking workers, delivering results (in completion order)
/// to `on_result` on the calling task. Stops early on cancel or when `on_result` fails.
pub(crate) async fn par_blocking<T, R>(
    shared: &Arc<Shared>,
    items: Vec<T>,
    threads: usize,
    f: impl Fn(&T) -> R + Send + Sync + 'static,
    mut on_result: impl FnMut(usize, &T, R) -> Result<()>,
) -> Result<()>
where
    T: Send + Sync + 'static,
    R: Send + 'static,
{
    if items.is_empty() {
        return Ok(());
    }
    let items = Arc::new(items);
    let f = Arc::new(f);
    let next = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(usize, R)>();
    let mut handles = Vec::new();
    for _ in 0..threads.clamp(1, items.len()) {
        let (items, f, next, stop, tx, shared) = (
            items.clone(),
            f.clone(),
            next.clone(),
            stop.clone(),
            tx.clone(),
            shared.clone(),
        );
        handles.push(tokio::task::spawn_blocking(move || {
            loop {
                if stop.load(Ordering::Relaxed) || shared.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= items.len() {
                    break;
                }
                if tx.send((i, f(&items[i]))).is_err() {
                    break;
                }
            }
        }));
    }
    drop(tx);
    let mut outcome = Ok(());
    while let Some((i, r)) = rx.recv().await {
        if let Err(e) = on_result(i, &items[i], r) {
            stop.store(true, Ordering::Relaxed);
            outcome = Err(e);
            break;
        }
    }
    drop(rx);
    for h in handles {
        h.await.map_err(join_err)?;
    }
    outcome
}

// ------------------------------------------------------------------ identifiers (stored form)

/// Identifiers as stored in `blobs.identifiers_json`: best candidate first, sources dropped.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct StoredIds {
    #[serde(default)]
    dois: Vec<String>,
    #[serde(default)]
    arxiv: Vec<String>,
    #[serde(default)]
    pmid: Vec<String>,
    #[serde(default)]
    pmcid: Vec<String>,
    #[serde(default)]
    nihms: Vec<String>,
    /// ISBN-13s (books).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) isbn: Vec<String>,
}

impl StoredIds {
    pub(crate) fn from_found(i: &paperca_pdf::Identifiers) -> Self {
        let mut dois: Vec<String> = Vec::new();
        for (d, _) in i.dois.iter().chain(i.biorxiv_doi.iter()) {
            if !dois.contains(d) {
                dois.push(d.clone());
            }
        }
        let names = |v: &[(String, paperca_pdf::IdSource)]| v.iter().map(|(s, _)| s.clone()).collect();
        StoredIds {
            dois,
            arxiv: names(&i.arxiv),
            pmid: names(&i.pmid),
            pmcid: names(&i.pmcid),
            nihms: names(&i.nihms),
            isbn: names(&i.isbn),
        }
    }

    /// Add what `other` has and `self` lacks; true when something was added.
    pub(crate) fn absorb(&mut self, other: StoredIds) -> bool {
        let mut added = false;
        for (mine, theirs) in [
            (&mut self.dois, other.dois),
            (&mut self.arxiv, other.arxiv),
            (&mut self.pmid, other.pmid),
            (&mut self.pmcid, other.pmcid),
            (&mut self.nihms, other.nihms),
            (&mut self.isbn, other.isbn),
        ] {
            for v in theirs {
                if !mine.contains(&v) {
                    mine.push(v);
                    added = true;
                }
            }
        }
        added
    }

    /// Identifiers the resolver can look up (NIHMS ids cannot be resolved directly).
    pub(crate) fn is_resolvable(&self) -> bool {
        !(self.dois.is_empty() && self.arxiv.is_empty() && self.pmid.is_empty() && self.pmcid.is_empty() && self.isbn.is_empty())
    }

    pub(crate) fn into_meta_input(self, head_text: String, front_text: String, pdf_info_title: Option<String>) -> MetaInput {
        MetaInput {
            dois: self.dois,
            arxiv_ids: self.arxiv,
            pmid: self.pmid.into_iter().next(),
            pmcid: self.pmcid.into_iter().next(),
            head_text,
            isbns: self.isbn,
            front_text,
            pdf_info_title,
        }
    }
}

// ------------------------------------------------------------------ cache files

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

pub(crate) fn head_path(parsed: &Path, sha: &str) -> PathBuf {
    parsed.join(sha).join("head.txt")
}

/// Front matter of a long document (stage `front`).
pub(crate) fn front_path(parsed: &Path, sha: &str) -> PathBuf {
    parsed.join(sha).join("front.txt")
}

fn pages_path(parsed: &Path, sha: &str) -> PathBuf {
    parsed.join(sha).join("pages.jsonl")
}

pub(crate) fn truncate_chars(s: &mut String, max: usize) {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
    }
}

// ------------------------------------------------------------------ inspect

enum Inspected {
    Done(Box<InspectRecord>),
    /// The PDF cannot be parsed (content-deterministic).
    Failed(String),
    /// Files could not be read right now (moved, permissions); stays pending.
    Skipped(String),
}

fn inspect_blob(task: &paperca_store::InspectTask, parsed: &Path) -> Inspected {
    let opts = InspectOptions::default();
    let mut last_io = String::from("no readable file");
    for (path, where_from) in &task.files {
        match paperca_pdf::inspect(Path::new(path), &opts) {
            Ok(info) => {
                let file_name = Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let ids = StoredIds::from_found(&info.identifiers(where_from.as_deref(), &file_name));
                let _ = write_atomic(&head_path(parsed, &task.sha256), info.head_text.as_bytes());
                let quality = match info.text_quality {
                    TextQuality::Good => "good",
                    TextQuality::Poor => "poor",
                    TextQuality::Empty => "empty",
                };
                return Inspected::Done(Box::new(InspectRecord {
                    page_count: info.page_count as i64,
                    pdf_kind: format!("{:?}", info.kind),
                    text_quality: quality.into(),
                    pdf_title: info.info.title.clone(),
                    has_identifiers: ids.is_resolvable(),
                    identifiers_json: serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into()),
                    pdf_info_json: serde_json::to_string(&info.info).unwrap_or_else(|_| "{}".into()),
                    ocr_pages_json: serde_json::to_string(&info.pages_needing_ocr).ok(),
                }));
            }
            Err(paperca_pdf::Error::Io(e)) => last_io = format!("{path}: {e}"),
            Err(e) => return Inspected::Failed(e.to_string()),
        }
    }
    Inspected::Skipped(last_io)
}

// ------------------------------------------------------------------ metadata

fn meta_input(t: &paperca_store::ResolveTask, parsed: &Path) -> MetaInput {
    let ids: StoredIds = serde_json::from_str(&t.identifiers_json).unwrap_or_default();
    ids.into_meta_input(
        std::fs::read_to_string(head_path(parsed, &t.sha256)).unwrap_or_default(),
        std::fs::read_to_string(front_path(parsed, &t.sha256)).unwrap_or_default(),
        t.pdf_title.clone(),
    )
}

fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
}

// ------------------------------------------------------------------ full text

struct TextJob {
    doc: WorkDoc,
    /// Primary blob and a present file holding it.
    blob: Option<(String, PathBuf)>,
}

enum Text {
    Done(String),
    Failed(String),
    None,
}

fn load_fulltext(job: &TextJob, parsed: &Path, cap: usize) -> Text {
    let Some((sha, path)) = &job.blob else {
        return Text::None;
    };
    let pages = match cached_pages(parsed, sha) {
        Some(p) => p,
        None => match extract_and_cache(parsed, sha, path) {
            Ok(p) => p,
            Err(e) => return Text::Failed(e),
        },
    };
    let mut out = String::new();
    for (_, t) in pages {
        out.push_str(&t);
        out.push('\n');
        if out.len() > cap.saturating_mul(4) {
            break;
        }
    }
    truncate_chars(&mut out, cap);
    Text::Done(out)
}

/// The cached per-page text of blob `sha` (`parsed/<sha>/pages.jsonl`), if present and
/// already OCR'd with the current engine (see `ocr::pages_fresh`).
pub(crate) fn cached_pages(parsed: &Path, sha: &str) -> Option<Vec<(u32, String)>> {
    if !crate::ocr::pages_fresh(parsed, sha) {
        return None;
    }
    let raw = std::fs::read_to_string(pages_path(parsed, sha)).ok()?;
    Some(
        raw.lines()
            .filter_map(|l| serde_json::from_str::<(u32, String)>(l).ok())
            .collect(),
    )
}

/// The cached per-page text of blob `sha`, whether or not it went through the current OCR
/// engine (for uses that do not need OCR text, e.g. embeddings that carry a page picture).
pub(crate) fn read_pages_any(parsed: &Path, sha: &str) -> Option<Vec<(u32, String)>> {
    let raw = std::fs::read_to_string(pages_path(parsed, sha)).ok()?;
    let v: Vec<(u32, String)> = raw.lines().filter_map(|l| serde_json::from_str::<(u32, String)>(l).ok()).collect();
    (!v.is_empty()).then_some(v)
}

/// Extract the per-page text of `path` (holding blob `sha`), OCR pages without a usable text
/// layer (at most `ocr::FULLTEXT_OCR_PAGES`), and write the cache. Blocking: seconds per
/// OCR'd page.
pub(crate) fn extract_and_cache(
    parsed: &Path,
    sha: &str,
    path: &Path,
) -> std::result::Result<Vec<(u32, String)>, String> {
    extract_and_cache_capped(parsed, sha, path, crate::ocr::FULLTEXT_OCR_PAGES)
}

/// [`extract_and_cache`] OCR'ing at most `ocr_cap` pages (the first that need it). A cache
/// that left pages out this way is rebuilt when the full text is read.
pub(crate) fn extract_and_cache_capped(
    parsed: &Path,
    sha: &str,
    path: &Path,
    ocr_cap: usize,
) -> std::result::Result<Vec<(u32, String)>, String> {
    let mut p = paperca_pdf::extract_pages(path).map_err(|e| e.to_string())?;
    crate::ocr::fill_pages(parsed, sha, path, &mut p, ocr_cap);
    let mut buf = String::new();
    for pg in &p {
        if let Ok(line) = serde_json::to_string(&(pg.n, &pg.text)) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    let _ = write_atomic(&pages_path(parsed, sha), buf.as_bytes());
    Ok(p.into_iter().map(|pg| (pg.n, pg.text)).collect())
}

fn work_doc(d: &paperca_store::WorkDetail) -> WorkDoc {
    WorkDoc {
        work_id: d.id,
        title: d.meta.title.clone().unwrap_or_default(),
        authors: d.authors.iter().map(|a| a.display_name.clone()).collect(),
        abstract_text: d.meta.abstract_text.clone().unwrap_or_default(),
        venue: d.meta.venue.clone().unwrap_or_default(),
        year: d.meta.year,
        keywords: d.meta.keywords.clone(),
        doi: d.meta.doi.clone(),
        file_names: d
            .blobs
            .iter()
            .flat_map(|b| b.files.iter())
            .filter_map(|f| Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect(),
        fulltext: String::new(),
    }
}

// ------------------------------------------------------------------ the run

impl Library {
    /// Run the whole pipeline once. Only one run at a time per `Library` (and its clones);
    /// a second call returns an error immediately. Per-file failures are counted in the
    /// report, never fatal. Cancellation (`cancel_run`) returns `Ok` with `cancelled = true`;
    /// all finished work is already persisted, so the next run continues from there.
    pub async fn run_pipeline(
        &self,
        opts: RunOptions,
        on_progress: impl Fn(Progress) + Send + Sync + 'static,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Report> {
        if self
            .shared
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(Error::Msg("a scan is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = RunGuard(self.shared.clone());
        let rep = Reporter::new(self.shared.clone(), on_progress, on_changed);
        match self.run_stages(&opts, &rep).await {
            Ok(r) => {
                let msg = r.cancelled.then(|| "cancelled".to_string());
                rep.progress(Stage::Done, 1, 1, msg);
                // papers removed by this run: their stored pictures go too
                self.prune_figures_in_background();
                Ok(r)
            }
            Err(e) => {
                rep.progress(Stage::Error, 0, 0, Some(e.to_string()));
                Err(e)
            }
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::SeqCst)
    }
}

/// Keep `items` whose sha is `only`, when a verdict run named one blob. `None` keeps all.
pub(crate) fn only_these<T>(only: &Option<String>, items: Vec<T>, sha: impl Fn(&T) -> &str) -> Vec<T> {
    match only {
        Some(want) => items.into_iter().filter(|item| sha(item) == want).collect(),
        None => items,
    }
}

impl Library {

    async fn run_stages(&self, opts: &RunOptions, rep: &Reporter) -> Result<Report> {
        let t_all = Instant::now();
        let mut r = Report::default();
        let mark = |r: &mut Report, name: &str, t: Instant| {
            r.stage_secs.push((name.to_string(), t.elapsed().as_secs_f64()));
        };
        std::fs::create_dir_all(&self.data_dir).map_err(|e| Error::Msg(e.to_string()))?;

        // A verdict run is about one file already in the database: do not walk the disk.
        if opts.only_sha.is_none() {
            // ---- discover + upsert + mark missing
            let t = Instant::now();
            self.stage_discover(opts, rep, &mut r).await?;
            mark(&mut r, "discover", t);
            if self.cancelled() {
                return Ok(self.finish(r, t_all, true));
            }

            // ---- hash
            let t = Instant::now();
            self.stage_hash(opts, rep, &mut r).await?;
            mark(&mut r, "hash", t);
            if self.cancelled() {
                return Ok(self.finish(r, t_all, true));
            }
        }

        // ---- inspect
        let t = Instant::now();
        self.stage_inspect(opts, rep, &mut r).await?;
        mark(&mut r, "inspect", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- T1 OCR of first pages without a text layer
        let t = Instant::now();
        self.stage_ocr(opts, rep, &mut r).await?;
        mark(&mut r, "ocr", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- model-only works to be read again from the start (opt-in)
        if opts.reread_model_works
            && let Some(version) = self.extract_version()
        {
            r.released = self.release_model_works(&version)?;
        }

        // ---- front matter of long documents (books)
        let t = Instant::now();
        self.stage_front(opts, rep, &mut r).await?;
        mark(&mut r, "front", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- metadata
        let t = Instant::now();
        self.stage_metadata(opts, rep, &mut r).await?;
        mark(&mut r, "metadata", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- local judgment of what is still unresolved
        let t = Instant::now();
        self.stage_classify(opts, rep, &mut r).await?;
        mark(&mut r, "classify", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- LLM metadata for unresolved papers without an identifier
        let t = Instant::now();
        self.stage_extract(opts, rep, &mut r).await?;
        mark(&mut r, "extract", t);
        if self.cancelled() {
            return Ok(self.finish(r, t_all, true));
        }

        // ---- Downloads organizer, auto mode: every recognised work (papers and scholarly books;
        // nothing else becomes a work), model-read ones too since a move can be undone; never
        // the Trash.
        if self.store.library().inbox_mode()? == paperca_store::InboxMode::Auto {
            let plan = self.organize_plan()?;
            let paths: Vec<String> = plan
                .items
                .iter()
                .filter(|i| i.action == crate::OrganizeAction::Move)
                .map(|i| i.path.clone())
                .collect();
            let paths: Vec<String> = if let Some(sha) = &opts.only_sha {
                // Only this file, and only the way a recognised download is filed.
                paths
                    .into_iter()
                    .filter(|p| {
                        self.store.files().by_path(p).ok().flatten().and_then(|f| f.blob_sha).as_deref()
                            == Some(sha.as_str())
                    })
                    .collect()
            } else {
                paths
            };
            if !paths.is_empty() {
                let res = self.organize_apply(&paths)?;
                r.organized = res.done.len();
                for f in res.failed {
                    tracing::warn!("organize {}: {}", f.path, f.error);
                }
            }
        }

        // ---- full text + index
        let t = Instant::now();
        self.stage_index(opts, rep, &mut r).await?;
        mark(&mut r, "index", t);

        // A one-file verdict run stops at indexing and filing. Vectors and the graph wait
        // for a full scan.
        if !self.cancelled() && opts.only_sha.is_none() {
            let t = Instant::now();
            self.stage_embed(opts, rep, &mut r).await?;
            mark(&mut r, "embed", t);
        }

        // ---- knowledge graph
        if !self.cancelled() && opts.only_sha.is_none() {
            let t = Instant::now();
            self.stage_graph(opts, rep, &mut r).await?;
            mark(&mut r, "graph", t);
        }

        // ---- discipline and sub-field (after the graph, so a new work is classified too)
        if !self.cancelled() {
            let t = Instant::now();
            self.stage_fields(opts, rep, &mut r).await?;
            mark(&mut r, "fields", t);
        }
        let cancelled = self.cancelled();
        if !cancelled && !opts.downloads_check && opts.only_sha.is_none() {
            self.store.settings().set(K_LAST_SCAN_AT, &now_ms())?;
        }
        Ok(self.finish(r, t_all, cancelled))
    }

    fn finish(&self, mut r: Report, t0: Instant, cancelled: bool) -> Report {
        r.cancelled = cancelled;
        r.total_secs = t0.elapsed().as_secs_f64();
        r
    }

    async fn stage_discover(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let mut roots = opts.scan_roots.clone();
        if roots.is_empty() {
            roots = self.store.library().scan_roots()?;
        }
        if roots.is_empty() {
            roots = vec![home_dir()];
        }
        r.roots = roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let mut rules = ExcludeRules::default();
        rules.exclude_app_data_dir(&self.data_dir);

        rep.progress(Stage::Discover, 0, 0, Some("searching for PDFs".into()));
        // Probing also triggers macOS's access prompt on first run.
        let (home, roots_probe) = (home_dir(), roots.clone());
        let blocked = tokio::task::spawn_blocking(move || blocked_protected_folders(&home, &roots_probe))
            .await
            .map_err(join_err)?;
        r.blocked_folders = blocked.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        if !opts.downloads_check {
            self.store.settings().set(K_BLOCKED_FOLDERS, &r.blocked_folders)?;
        }
        let roots2 = roots.clone();
        // The periodic Downloads check walks the folder: Spotlight indexes a fresh download
        // only after a while, and the check must see it now.
        let walk = opts.downloads_check;
        let d = tokio::task::spawn_blocking(move || {
            if walk { discover_walking(&roots2, &rules) } else { discover_with_stats(&roots2, &rules) }
        })
            .await
            .map_err(join_err)?
            .map_err(|e| Error::Msg(format!("discover: {e:#}")))?;
        r.pdfs_found = d.files.len();
        r.excluded_by_rule = d.excluded_files;
        r.dataless = d.files.iter().filter(|f| f.dataless).count();
        if self.cancelled() {
            return Ok(());
        }

        let total = d.files.len();
        let store = self.store.clone();
        let root_strs = r.roots.clone();
        let shared = self.shared.clone();
        let mut seen = Vec::with_capacity(total);
        for (i, chunk) in d.files.chunks(200).enumerate() {
            let rows: Vec<FoundFileRow> = chunk
                .iter()
                .map(|f| FoundFileRow {
                    path: f.path.to_string_lossy().into_owned(),
                    size: f.size as i64,
                    mtime_ms: f.mtime_ms,
                    dev: f.dev as i64,
                    inode: f.inode as i64,
                    dataless: f.dataless,
                    where_from: f.where_from.clone(),
                    role: FileRole::Linked,
                })
                .collect();
            let store2 = store.clone();
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<(i64, Change)>> {
                rows.iter()
                    .map(|row| Ok(store2.files().upsert_found(row)?))
                    .collect()
            })
            .await
            .map_err(join_err)??;
            for (id, ch) in res {
                seen.push(id);
                match ch {
                    Change::New => r.new_files += 1,
                    Change::Modified => r.modified_files += 1,
                    Change::Unchanged => {}
                }
            }
            rep.progress(Stage::Discover, ((i + 1) * 200).min(total), total, None);
            if shared.cancel.load(Ordering::SeqCst) {
                return Ok(());
            }
        }
        // Only a complete discovery may declare files missing; with a protected
        // folder unreadable, its files would wrongly look deleted.
        if r.blocked_folders.is_empty() {
            r.newly_missing = store.files().mark_missing_except(&seen, &root_strs)?;
        }
        rep.progress(Stage::Discover, total, total, None);
        Ok(())
    }

    pub(crate) async fn stage_hash(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let todo = self.store.files().needing_hash()?;
        let total = todo.len();
        let mut done = 0;
        rep.progress(Stage::Hash, 0, total, None);
        for chunk in todo.chunks(48) {
            if self.cancelled() {
                return Ok(());
            }
            let paths: Vec<PathBuf> = chunk.iter().map(|f| PathBuf::from(&f.path)).collect();
            let threads = opts.hash_threads;
            let results = tokio::task::spawn_blocking(move || hash_many(&paths, threads))
                .await
                .map_err(join_err)?;
            for (rec, res) in chunk.iter().zip(results) {
                match res {
                    Ok(sha) => {
                        self.store.files().set_hash(rec.id, &sha)?;
                        r.hashed += 1;
                    }
                    Err(e) => {
                        tracing::warn!("hash failed: {e:#}");
                        r.hash_failed += 1;
                    }
                }
            }
            done += chunk.len();
            rep.progress(Stage::Hash, done, total, None);
        }
        Ok(())
    }

    pub(crate) async fn stage_inspect(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let tasks = only_these(&opts.only_sha, self.store.pipeline().inspect_queue()?, |t| t.sha256.as_str());
        let total = tasks.len();
        let parsed = self.parsed_dir();
        let mut done = 0;
        rep.progress(Stage::Inspect, 0, total, None);
        let store = self.store.clone();
        par_blocking(
            &self.shared,
            tasks,
            opts.inspect_threads,
            move |t| inspect_blob(t, &parsed),
            |_, task, res| {
                match res {
                    Inspected::Done(rec) => {
                        store.pipeline().mark_inspected(&task.sha256, &rec)?;
                        r.inspected += 1;
                        r.with_identifiers += rec.has_identifiers as usize;
                    }
                    Inspected::Failed(e) => {
                        store.pipeline().mark_inspect_failed(&task.sha256, &e)?;
                        r.inspect_failed += 1;
                    }
                    Inspected::Skipped(e) => {
                        tracing::warn!("inspect skipped {}: {e}", task.sha256);
                        r.inspect_skipped += 1;
                    }
                }
                done += 1;
                rep.progress(Stage::Inspect, done, total, None);
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn stage_metadata(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let matcher: Option<String> = self.store.settings().get(MATCHER_KEY)?;
        // A one-file run must not send every old title mismatch back onto the queue.
        if opts.only_sha.is_none() && matcher.as_deref() != Some(paperca_meta::TITLE_MATCH_VERSION) {
            self.store.pipeline().requeue_title_mismatches()?;
            self.store.settings().set(MATCHER_KEY, paperca_meta::TITLE_MATCH_VERSION)?;
        }
        let tasks = only_these(&opts.only_sha, self.store.pipeline().resolve_queue()?, |t| t.sha256.as_str());
        let total = tasks.len();
        rep.progress(Stage::Metadata, 0, total, None);
        if tasks.is_empty() {
            return Ok(());
        }
        let cache_dir = self.meta_cache_dir();
        std::fs::create_dir_all(&cache_dir).map_err(|e| Error::Msg(e.to_string()))?;
        let before = count_files(&cache_dir);
        let resolver = Arc::new(Resolver::new(MetaConfig::new(&cache_dir).with_mailto(opts.mailto.clone()))?);
        let parsed = Arc::new(self.parsed_dir());
        let shared = self.shared.clone();

        let mut stream = futures::stream::iter(tasks)
            .map(|t| {
                let (resolver, parsed, shared) = (resolver.clone(), parsed.clone(), shared.clone());
                async move {
                    if shared.cancel.load(Ordering::SeqCst) {
                        return (t, None);
                    }
                    let input = meta_input(&t, &parsed);
                    let res = resolver.resolve(&input).await;
                    (t, Some(res))
                }
            })
            .buffer_unordered(opts.resolve_concurrency.max(1));

        let (mut done, mut batch) = (0usize, 0usize);
        while let Some((task, res)) = stream.next().await {
            let Some(res) = res else { continue };
            let pl = self.store.pipeline();
            match res {
                Ok(Resolution::Resolved(found)) => {
                    let works = self.store.works();
                    let work_id = works.upsert_resolved(&found.meta, &found.provenance)?;
                    works.link_blob(&task.sha256, work_id, None)?;
                    if let Some(doi) = &found.published_version_doi {
                        works.set_published_version_doi(work_id, doi)?;
                    }
                    pl.set_meta_outcome(&task.sha256, MetaOutcome::Resolved, None, None, found.verified)?;
                    r.resolved += 1;
                    batch += 1;
                }
                Ok(Resolution::Unresolved { reason }) => {
                    // "no identifier produced a record" means every lookup came back empty;
                    // otherwise records exist but none is this PDF.
                    let why = if reason.starts_with("no identifier produced") {
                        "lookup failed"
                    } else {
                        "title mismatch"
                    };
                    pl.set_meta_outcome(&task.sha256, MetaOutcome::Unresolved, Some(why), Some(&reason), false)?;
                    r.unresolved += 1;
                }
                Err(e) => {
                    pl.set_meta_outcome(
                        &task.sha256,
                        MetaOutcome::Failed,
                        Some("lookup failed"),
                        Some(&e.to_string()),
                        false,
                    )?;
                    r.lookup_failed += 1;
                }
            }
            done += 1;
            rep.progress(Stage::Metadata, done, total, None);
            if batch >= opts.batch_size.max(1) {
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
        r.api_requests = count_files(&cache_dir).saturating_sub(before);
        Ok(())
    }

    pub(crate) async fn stage_index(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let pl = self.store.pipeline();
        let index = {
            let had_dir = self.index_dir().join("meta.json").exists();
            let idx = self.index()?;
            // Index directory lost or empty while the database has works: rebuild from the DB.
            // A one-file run must not mark every work dirty, and must not write a single
            // document into an empty index (that would hide the missing rest from the rebuild).
            if opts.only_sha.is_none() && idx.num_docs() == 0 && self.store.works().count()? > 0 {
                pl.mark_all_dirty()?;
                r.index_rebuilt = !had_dir;
            }
            idx
        };
        let mut dirty = pl.dirty_works()?;
        if let Some(sha) = &opts.only_sha {
            let wid = pl.work_id_of(sha)?;
            let empty_shared = index.num_docs() == 0 && self.store.works().count()? > 1;
            if empty_shared {
                dirty.clear();
            } else {
                dirty.retain(|id| wid == Some(*id));
            }
        }
        let total = dirty.len();
        rep.progress(Stage::Index, 0, total, None);
        let parsed = Arc::new(self.parsed_dir());
        let cap = opts.fulltext_cap_chars;
        let mut done = 0;
        for chunk in dirty.chunks(opts.batch_size.max(1)) {
            if self.cancelled() {
                break;
            }
            let mut jobs: Vec<TextJob> = Vec::new();
            for id in chunk {
                let Some(d) = self.store.works().get(*id)? else { continue };
                let primary = d
                    .primary_blob_sha
                    .clone()
                    .or_else(|| d.blobs.first().map(|b| b.sha256.clone()));
                let blob = primary.and_then(|sha| {
                    let path = d
                        .blobs
                        .iter()
                        .find(|b| b.sha256 == sha)
                        .and_then(|b| b.files.iter().find(|f| f.state == "present"))
                        .map(|f| PathBuf::from(&f.path))?;
                    Some((sha, path))
                });
                jobs.push(TextJob { doc: work_doc(&d), blob });
            }
            let jobs: Vec<Arc<TextJob>> = jobs.into_iter().map(Arc::new).collect();
            let mut texts: Vec<Option<Text>> = (0..jobs.len()).map(|_| None).collect();
            let p2 = parsed.clone();
            par_blocking(
                &self.shared,
                jobs.clone(),
                opts.text_threads,
                move |j: &Arc<TextJob>| load_fulltext(j, &p2, cap),
                |i, _, t| {
                    texts[i] = Some(t);
                    Ok(())
                },
            )
            .await?;
            // A cancelled chunk is incomplete: leave it dirty for the next run.
            if self.cancelled() {
                break;
            }
            let mut ids = Vec::with_capacity(jobs.len());
            {
                let mut w = index.writer()?;
                for (job, text) in jobs.iter().zip(texts) {
                    let mut doc = job.doc.clone();
                    let sha = job.blob.as_ref().map(|(s, _)| s.as_str());
                    match text {
                        Some(Text::Done(t)) => {
                            doc.fulltext = t;
                            if let Some(s) = sha {
                                self.store.pipeline().set_text_state(s, "done")?;
                            }
                            r.text_extracted += 1;
                        }
                        Some(Text::Failed(e)) => {
                            tracing::warn!("text extraction failed for work {}: {e}", doc.work_id);
                            if let Some(s) = sha {
                                self.store.pipeline().set_text_state(s, "failed")?;
                            }
                            r.text_failed += 1;
                        }
                        _ => {}
                    }
                    ids.push(doc.work_id);
                    w.upsert(&doc)?;
                }
                w.commit()?;
            }
            self.store.pipeline().mark_indexed(&ids)?;
            r.indexed += ids.len();
            done += chunk.len();
            rep.progress(Stage::Index, done, total, None);
            rep.changed();
        }
        Ok(())
    }
}

impl From<IndexError> for Error {
    fn from(e: IndexError) -> Self {
        Error::Msg(format!("index: {e}"))
    }
}

impl From<paperca_meta::Error> for Error {
    fn from(e: paperca_meta::Error) -> Self {
        Error::Msg(format!("metadata: {e}"))
    }
}
