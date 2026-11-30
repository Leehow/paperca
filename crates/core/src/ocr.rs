//! T1 OCR in the pipeline (DESIGN §6, §7.3).
//!
//! * Stage `ocr` (after `inspect`, before `metadata`): blobs whose first pages have no usable
//!   text layer get those pages OCR'd (at most [`HEAD_PAGES`]); OCR text replaces the text
//!   layer page by page where it is better, `head.txt`, text quality and identifiers are
//!   rewritten, and everything decided from the old text (metadata outcome, classify,
//!   extract) starts over.
//! * Full text (`pages.jsonl`, read by the index and the agent): pages without usable text
//!   get OCR text too, at most [`FULLTEXT_OCR_PAGES`] pages per blob; the rest are skipped
//!   and noted in `pages.ocr.json`.
//!
//! OCR results are cached per page in `parsed/<sha>/ocr.jsonl` keyed by the engine version, so
//! the head pages are never read twice. The engine is process-wide (Vision on macOS, none
//! elsewhere); [`set_ocr_engine`] swaps it (tests, or turning OCR off).

use crate::library::Library;
use crate::pipeline::{Report, Reporter, RunOptions, Stage, StoredIds, head_path, par_blocking, write_atomic};
use crate::Result;
use paperca_pdf::{InspectOptions, OcrEngine, OcrPage, PageText, TextQuality};
use paperca_store::{OcrHead, OcrOutcome, OcrRecord, OcrTask};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// Leading pages the stage OCRs (the pages metadata and classification read).
pub const HEAD_PAGES: u32 = 2;
/// Cap on OCR'd pages per blob for the full text; later pages of longer scans stay blank.
pub const FULLTEXT_OCR_PAGES: usize = 80;
/// Text-layer extraction limit for the head pages.
const LAYER_TIMEOUT: Duration = Duration::from_secs(60);

// ------------------------------------------------------------------ engine

type Engine = Option<Arc<dyn OcrEngine>>;

static OVERRIDE: RwLock<Option<Engine>> = RwLock::new(None);
static DEFAULT: OnceLock<Engine> = OnceLock::new();

/// The OCR engine in use, if any.
pub fn ocr_engine() -> Option<Arc<dyn OcrEngine>> {
    if let Some(e) = OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return e.clone();
    }
    DEFAULT.get_or_init(paperca_pdf::ocr::default_engine).clone()
}

/// Replace the process-wide engine (`None` turns OCR off). For tests and settings.
pub fn set_ocr_engine(engine: Option<Arc<dyn OcrEngine>>) {
    *OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = Some(engine);
}

// ------------------------------------------------------------------ per-page cache

#[derive(Serialize, Deserialize)]
struct CachedPage {
    v: String,
    n: u32,
    text: String,
    conf: f32,
    lines: u32,
}

fn ocr_cache_path(parsed: &Path, sha: &str) -> PathBuf {
    parsed.join(sha).join("ocr.jsonl")
}

fn read_cache(parsed: &Path, sha: &str, version: &str) -> BTreeMap<u32, OcrPage> {
    let Ok(raw) = std::fs::read_to_string(ocr_cache_path(parsed, sha)) else {
        return BTreeMap::new();
    };
    raw.lines()
        .filter_map(|l| serde_json::from_str::<CachedPage>(l).ok())
        .filter(|c| c.v == version)
        .map(|c| (c.n, OcrPage { n: c.n, text: c.text, confidence: c.conf, lines: c.lines, ..Default::default() }))
        .collect()
}

fn write_cache(parsed: &Path, sha: &str, version: &str, pages: &BTreeMap<u32, OcrPage>) {
    let mut buf = String::new();
    for p in pages.values() {
        let c = CachedPage { v: version.into(), n: p.n, text: p.text.clone(), conf: p.confidence, lines: p.lines };
        if let Ok(line) = serde_json::to_string(&c) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    let _ = write_atomic(&ocr_cache_path(parsed, sha), buf.as_bytes());
}

/// OCR `pages` of `path` (blob `sha`), reusing and extending the per-page cache. Pages that
/// failed (timeout, render error) are returned with `error` set and not cached.
pub(crate) fn ocr_cached(
    engine: &dyn OcrEngine,
    parsed: &Path,
    sha: &str,
    path: &Path,
    pages: &[u32],
) -> paperca_pdf::Result<Vec<OcrPage>> {
    let version = engine.version();
    let mut cache = read_cache(parsed, sha, version);
    let missing: Vec<u32> = pages.iter().copied().filter(|n| !cache.contains_key(n)).collect();
    let mut failed = Vec::new();
    if !missing.is_empty() {
        let fresh = engine.ocr_pages(path, &missing)?;
        let mut added = false;
        for p in fresh {
            if p.error.is_some() {
                failed.push(p);
            } else {
                cache.insert(p.n, p);
                added = true;
            }
        }
        if added {
            write_cache(parsed, sha, version, &cache);
        }
    }
    let mut out: Vec<OcrPage> = pages.iter().filter_map(|n| cache.get(n).cloned()).collect();
    out.extend(failed);
    Ok(out)
}

// ------------------------------------------------------------------ full text

/// What OCR did to a blob's `pages.jsonl` (`parsed/<sha>/pages.ocr.json`).
#[derive(Debug, Default, Serialize, Deserialize)]
struct PagesNote {
    /// Engine version, `""` when no engine was available.
    version: String,
    /// The page cap this cache was built with.
    #[serde(default)]
    cap: usize,
    /// Pages whose text came from OCR.
    ocr_pages: Vec<u32>,
    /// Pages that needed OCR beyond the cap (left as they were).
    skipped: Vec<u32>,
    /// Pages whose OCR failed (timeout, render error); retried when the cache is rebuilt.
    failed: Vec<u32>,
    /// Which page selection built it ([`PAGES_RULE`]).
    #[serde(default)]
    rule: u32,
}

/// The page selection of [`fill_pages`]: 2 also takes pages whose only text is a line
/// repeated on every page (a download stamp over a scan). Older caches are rebuilt.
const PAGES_RULE: u32 = 2;

fn note_path(parsed: &Path, sha: &str) -> PathBuf {
    parsed.join(sha).join("pages.ocr.json")
}

/// Whether a cached `pages.jsonl` of blob `sha` already went through the current OCR engine
/// (always true without an engine). Caches written before OCR existed, or with a smaller page
/// cap than the full-text one that left pages out, are stale. Pages whose
/// OCR failed are not retried until the engine version changes: a page that times out would
/// otherwise cost a minute on every read.
pub(crate) fn pages_fresh(parsed: &Path, sha: &str) -> bool {
    let Some(engine) = ocr_engine() else { return true };
    std::fs::read_to_string(note_path(parsed, sha))
        .ok()
        .and_then(|s| serde_json::from_str::<PagesNote>(&s).ok())
        .is_some_and(|n| n.version == engine.version() && n.rule >= PAGES_RULE && (n.skipped.is_empty() || n.cap >= FULLTEXT_OCR_PAGES))
}

/// OCR the pages of `pages` (full text of `path`, blob `sha`) whose text layer is flagged or
/// empty, first `cap` of them, and put the OCR text in where it is better. Writes the note.
/// Blocking.
pub(crate) fn fill_pages(parsed: &Path, sha: &str, path: &Path, pages: &mut [PageText], cap: usize) {
    let mut note = PagesNote { cap, rule: PAGES_RULE, ..Default::default() };
    if let Some(engine) = ocr_engine() {
        note.version = engine.version().to_string();
        let mut want = paperca_pdf::ocr_candidates(pages, false);
        if want.len() > cap {
            note.skipped = want.split_off(cap);
            tracing::info!(
                "OCR of {sha}: {} pages need it, first {cap} read, {} skipped",
                want.len() + note.skipped.len(),
                note.skipped.len()
            );
        }
        if !want.is_empty() {
            match ocr_cached(&*engine, parsed, sha, path, &want) {
                Ok(res) => {
                    for o in res {
                        if o.error.is_some() {
                            note.failed.push(o.n);
                            continue;
                        }
                        if let Some(p) = pages.iter_mut().find(|p| p.n == o.n)
                            && paperca_pdf::prefer_ocr(p, &o)
                        {
                            p.text = o.text;
                            note.ocr_pages.push(o.n);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("OCR of {sha} failed: {e}");
                    note.failed = want;
                }
            }
        }
    }
    if let Ok(s) = serde_json::to_string(&note) {
        let _ = write_atomic(&note_path(parsed, sha), s.as_bytes());
    }
}

// ------------------------------------------------------------------ the stage

pub(crate) enum HeadOcr {
    Done(OcrRecord),
    /// No file could be read right now; stays queued.
    Skipped(String),
}

fn quality_str(q: TextQuality) -> &'static str {
    match q {
        TextQuality::Good => "good",
        TextQuality::Poor => "poor",
        TextQuality::Empty => "empty",
    }
}

/// OCR the head pages of one blob and fuse them with its text layer. Blocking.
pub(crate) fn ocr_head(engine: &dyn OcrEngine, task: &OcrTask, parsed: &Path) -> HeadOcr {
    let t0 = Instant::now();
    let version = engine.version().to_string();
    let rec = |outcome, detail: Option<String>, head| OcrRecord {
        version: version.clone(),
        outcome,
        detail,
        ms: t0.elapsed().as_millis() as i64,
        head,
    };
    let opts = InspectOptions::default();
    let mut last_io = String::from("no readable file");
    for (path, where_from) in &task.files {
        let p = Path::new(path);
        let mut info = match paperca_pdf::inspect(p, &opts) {
            Ok(i) => i,
            Err(paperca_pdf::Error::Io(e)) => {
                last_io = format!("{path}: {e}");
                continue;
            }
            Err(e) => return HeadOcr::Done(rec(OcrOutcome::Failed, Some(e.to_string()), None)),
        };
        let head_n = HEAD_PAGES.min(info.page_count).max(1);
        let head: Vec<u32> = (1..=head_n).collect();
        let layer = match paperca_pdf::extract_some_pages(p, Some(&head), Some(LAYER_TIMEOUT)) {
            Ok(l) => l,
            Err(paperca_pdf::Error::Io(e)) => {
                last_io = format!("{path}: {e}");
                continue;
            }
            Err(e) => return HeadOcr::Done(rec(OcrOutcome::Failed, Some(e.to_string()), None)),
        };
        let want = paperca_pdf::ocr_candidates(&layer, true);
        if want.is_empty() {
            return HeadOcr::Done(rec(OcrOutcome::NoText, Some("text layer kept: no page needs OCR".into()), None));
        }
        let ocr = match ocr_cached(engine, parsed, &task.sha256, p, &want) {
            Ok(o) => o,
            Err(paperca_pdf::Error::Io(e)) => {
                last_io = format!("{path}: {e}");
                continue;
            }
            Err(e) => return HeadOcr::Done(rec(OcrOutcome::Failed, Some(e.to_string()), None)),
        };
        let errors: Vec<String> = ocr.iter().filter_map(|o| o.error.as_ref().map(|e| format!("page {}: {e}", o.n))).collect();
        // A timeout may not repeat: leave the blob queued for the next run instead of
        // recording a verdict for this engine version.
        if ocr.iter().any(|o| o.transient) {
            return HeadOcr::Skipped(errors.join("; "));
        }
        let used = paperca_pdf::fuse_head(&mut info, &layer, &ocr, opts.head_chars);
        if used.is_empty() {
            return HeadOcr::Done(if errors.len() == ocr.len() && !errors.is_empty() {
                rec(OcrOutcome::Failed, Some(errors.join("; ")), None)
            } else {
                rec(OcrOutcome::NoText, (!errors.is_empty()).then(|| errors.join("; ")), None)
            });
        }
        let file_name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ids = StoredIds::from_found(&info.identifiers(where_from.as_deref(), &file_name));
        let _ = write_atomic(&head_path(parsed, &task.sha256), info.head_text.as_bytes());
        let detail = format!(
            "OCR text on page {}{}",
            used.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
            if errors.is_empty() { String::new() } else { format!("; {}", errors.join("; ")) }
        );
        return HeadOcr::Done(rec(
            OcrOutcome::Text,
            Some(detail),
            Some(OcrHead {
                text_quality: quality_str(info.text_quality).into(),
                has_identifiers: ids.is_resolvable(),
                identifiers_json: serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into()),
            }),
        ));
    }
    HeadOcr::Skipped(last_io)
}

impl Library {
    pub(crate) async fn stage_ocr(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let Some(engine) = ocr_engine() else { return Ok(()) };
        let tasks = crate::pipeline::only_these(&opts.only_sha, self.store.pipeline().ocr_queue(engine.version())?, |t| t.sha256.as_str());
        let total = tasks.len();
        // Like classify / extract: no event when there is nothing to read.
        if tasks.is_empty() {
            return Ok(());
        }
        rep.progress(Stage::Ocr, 0, total, None);
        let parsed = self.parsed_dir();
        let store = self.store.clone();
        let mut done = 0;
        par_blocking(
            &self.shared,
            tasks,
            opts.ocr_threads,
            move |t| ocr_head(&*engine, t, &parsed),
            |_, task, res| {
                match res {
                    HeadOcr::Done(rec) => {
                        match rec.outcome {
                            OcrOutcome::Text => r.ocr_text += 1,
                            OcrOutcome::NoText => r.ocr_no_text += 1,
                            OcrOutcome::Failed => {
                                tracing::warn!("OCR failed for {}: {:?}", task.sha256, rec.detail);
                                r.ocr_failed += 1
                            }
                        }
                        store.pipeline().set_ocr(&task.sha256, &rec)?;
                    }
                    HeadOcr::Skipped(e) => tracing::warn!("OCR skipped {}: {e}", task.sha256),
                }
                done += 1;
                rep.progress(Stage::Ocr, done, total, None);
                if done % 10 == 0 {
                    rep.changed();
                }
                Ok(())
            },
        )
        .await?;
        rep.changed();
        Ok(())
    }
}
