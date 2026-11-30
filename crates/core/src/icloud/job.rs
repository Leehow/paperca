//! The download job: materialize the chosen placeholders (3 at a time, per-file timeout,
//! cancellable), run the normal pipeline stages on what arrived, then copy the files that are
//! papers into the library. One job at a time, mutually exclusive with a scan.

use super::backend::IcloudBackend;
use crate::filing::{NameParts, copy_into_library};
use super::tildify;
use crate::judge::{PaperJudge, SCHOLARLY_LABELS};
use crate::library::Library;
use crate::pipeline::{Report, Reporter, RunGuard, RunOptions, head_path, join_err};
use crate::{Error, Result, home_dir};
use futures::StreamExt;
use paperca_store::{FileRole, FoundFileRow, Store};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    /// Files requested from iCloud at the same time.
    pub concurrency: usize,
    /// Per-file wait for the download to finish.
    pub timeout: Duration,
    /// How often a requested file is checked.
    pub poll: Duration,
    /// Consecutive polls with the same size before a file counts as complete.
    pub stable_polls: u32,
    /// A file with no resolved work counts as a paper when the doc-type model says a scholarly
    /// type with at least this confidence.
    pub min_paper_confidence: f32,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        DownloadOptions {
            concurrency: 3,
            timeout: Duration::from_secs(15 * 60),
            poll: Duration::from_millis(500),
            stable_polls: 2,
            min_paper_confidence: 0.85,
        }
    }
}

/// `icloud-progress` payload. `stage`: `download` | `hash` | `inspect` | `metadata` | `copy` |
/// `index` | `done` | `error` (`current` then holds the message).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudProgress {
    pub done: u64,
    pub total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current: Option<String>,
    pub stage: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudFailure {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct IcloudSummary {
    pub requested: usize,
    /// Files that are now local (including ones that already were).
    pub downloaded: usize,
    /// Files identified as papers (resolved to a work, or a confident scholarly doc type).
    pub papers: usize,
    /// New copies made in the library by this job.
    pub copied: usize,
    /// Papers that already had a copy in the library.
    pub already_in_library: usize,
    pub cancelled: bool,
    /// Library folder for display (`~/Papers`).
    pub library_root: String,
    pub failures: Vec<IcloudFailure>,
}

// ------------------------------------------------------------------ waiting for one file

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DlError {
    Cancelled,
    Timeout,
    Failed(String),
}

/// Ask for the download and wait until the file is real: not dataless and the same size on
/// `stable_polls` consecutive checks. A file that is already local returns immediately.
pub(crate) fn wait_materialized(
    backend: &dyn IcloudBackend,
    path: &Path,
    o: &DownloadOptions,
    cancel: &AtomicBool,
) -> std::result::Result<u64, DlError> {
    let st = backend.state(path).map_err(DlError::Failed)?;
    if !st.dataless {
        return Ok(st.size);
    }
    backend.start_download(path).map_err(DlError::Failed)?;
    let start = Instant::now();
    let (mut last, mut stable) = (None, 0u32);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DlError::Cancelled);
        }
        if start.elapsed() > o.timeout {
            return Err(DlError::Timeout);
        }
        std::thread::sleep(o.poll);
        let st = backend.state(path).map_err(DlError::Failed)?;
        if st.dataless {
            (last, stable) = (None, 0);
            continue;
        }
        if last == Some(st.size) {
            stable += 1;
        } else {
            (last, stable) = (Some(st.size), 1);
        }
        if stable >= o.stable_polls.max(1) {
            return Ok(st.size);
        }
    }
}

// ------------------------------------------------------------------ copying one file

#[derive(Debug, Default)]
struct One {
    paper: bool,
    copied: bool,
    already: bool,
    error: Option<String>,
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Decide whether the freshly downloaded file at `path` is a paper and, if so, copy it.
fn handle_one(
    store: &Store,
    judge: &dyn PaperJudge,
    parsed: &Path,
    root: &Path,
    path: &str,
    min_conf: f32,
) -> One {
    let go = || -> Result<One> {
        let Some(info) = store.icloud().blob_for_path(path)? else {
            // Not hashed or unreadable: nothing to say about it.
            return Ok(One::default());
        };
        let p = Path::new(path);
        let mut paper = info.work_id.is_some();
        if !paper {
            // The classify stage already judged this blob: an identifier in its name or origin
            // makes it a paper; a first-page judgment counts when it is a confident scholarly type.
            match info.classify_by.as_deref() {
                Some("identifier") => paper = true,
                Some("head") => {
                    paper = info.doc_type.as_deref().is_some_and(|d| SCHOLARLY_LABELS.contains(&d))
                        && info.doc_type_conf.unwrap_or(0.0) >= f64::from(min_conf);
                }
                _ => {
                    let head = std::fs::read_to_string(head_path(parsed, &info.sha256)).unwrap_or_default();
                    if !head.trim().is_empty() {
                        let file_name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let ans = judge.doc_type_from_head(&head, &file_name);
                        store.icloud().set_doc_type(&info.sha256, &ans.label, f64::from(ans.confidence))?;
                        paper = ans.is_confident_paper(min_conf);
                    }
                }
            }
        }
        if !paper {
            return Ok(One::default());
        }
        if store.icloud().has_managed_copy(&info.sha256)? {
            return Ok(One { paper: true, already: true, ..One::default() });
        }
        let meta = match info.work_id {
            Some(id) => store.icloud().naming_meta(id)?,
            None => None,
        }
        .unwrap_or_default();
        let parts = NameParts {
            title: meta.title.or(info.pdf_title.clone()),
            year: meta.year,
            first_author_family: meta.first_author_family,
            fallback_stem: file_stem(p),
        };
        copy_into_library(store, root, p, &info.sha256, &parts)?;
        Ok(One { paper: true, copied: true, ..One::default() })
    };
    match go() {
        Ok(o) => o,
        // A failed copy still leaves a paper behind; report it as one with an error.
        Err(e) => One { paper: true, error: Some(e.to_string()), ..One::default() },
    }
}

fn base_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn found_row_now(path: &Path) -> Option<FoundFileRow> {
    let f = paperca_scan::stat_found(path)?;
    Some(FoundFileRow {
        path: f.path.to_string_lossy().into_owned(),
        size: f.size as i64,
        mtime_ms: f.mtime_ms,
        dev: f.dev as i64,
        inode: f.inode as i64,
        dataless: f.dataless,
        where_from: f.where_from,
        role: FileRole::Linked,
    })
}

struct Tally {
    done: AtomicU64,
    bytes: AtomicU64,
}

type Emit = Arc<dyn Fn(IcloudProgress) + Send + Sync>;

impl Library {
    /// Download the given placeholders and process them. Only paths the scan recorded as
    /// placeholders are accepted. Errors on single files are collected in the summary; the
    /// job itself only fails on database or pipeline errors. Cancel with `cancel_run`.
    pub async fn download_icloud(
        &self,
        paths: Vec<String>,
        opts: DownloadOptions,
        on_progress: impl Fn(IcloudProgress) + Send + Sync + 'static,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<IcloudSummary> {
        if self
            .shared
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(Error::Msg("a scan or download is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = RunGuard(self.shared.clone());
        let emit: Emit = Arc::new(on_progress);
        let changed: Arc<dyn Fn() + Send + Sync> = Arc::new(on_changed);
        match self.run_icloud(paths, &opts, &emit, &changed).await {
            Ok(s) => {
                let n = s.downloaded as u64;
                emit(IcloudProgress { done: n, total: n, bytes_done: 0, bytes_total: 0, current: None, stage: "done" });
                Ok(s)
            }
            Err(e) => {
                emit(IcloudProgress {
                    done: 0,
                    total: 0,
                    bytes_done: 0,
                    bytes_total: 0,
                    current: Some(e.to_string()),
                    stage: "error",
                });
                Err(e)
            }
        }
    }

    async fn run_icloud(
        &self,
        paths: Vec<String>,
        opts: &DownloadOptions,
        emit: &Emit,
        changed: &Arc<dyn Fn() + Send + Sync>,
    ) -> Result<IcloudSummary> {
        let deps = self.icloud_deps();
        let known: HashMap<String, i64> = self
            .store
            .icloud()
            .placeholders()?
            .into_iter()
            .map(|r| (r.path, r.size))
            .collect();
        let mut summary = IcloudSummary { requested: paths.len(), ..Default::default() };
        let mut seen = HashSet::new();
        let mut targets: Vec<(String, u64)> = Vec::new();
        for p in paths {
            if !seen.insert(p.clone()) {
                continue;
            }
            match known.get(&p) {
                Some(sz) => targets.push((p, (*sz).max(0) as u64)),
                None => summary.failures.push(IcloudFailure {
                    path: p,
                    error: "not a known iCloud placeholder".into(),
                }),
            }
        }
        let total = targets.len() as u64;
        let bytes_total: u64 = targets.iter().map(|t| t.1).sum();
        let tally = Arc::new(Tally { done: AtomicU64::new(0), bytes: AtomicU64::new(0) });
        let ev = {
            let tally = tally.clone();
            move |stage: &'static str, done: u64, total: u64, current: Option<String>| IcloudProgress {
                done,
                total,
                bytes_done: tally.bytes.load(Ordering::Relaxed),
                bytes_total,
                current,
                stage,
            }
        };

        // ---- download
        emit(ev("download", 0, total, None));
        let mut downloaded: Vec<String> = Vec::new();
        {
            let (backend, shared) = (deps.backend.clone(), self.shared.clone());
            let mut stream = futures::stream::iter(targets)
                .map(|(path, size)| {
                    let (backend, shared, opts, emit, tally) =
                        (backend.clone(), shared.clone(), opts.clone(), emit.clone(), tally.clone());
                    let ev = ev.clone();
                    async move {
                        if shared.cancel.load(Ordering::SeqCst) {
                            return (path, size, Err(DlError::Cancelled));
                        }
                        emit(ev("download", tally.done.load(Ordering::Relaxed), total, Some(base_name(&path))));
                        let p2 = path.clone();
                        let r = tokio::task::spawn_blocking(move || {
                            wait_materialized(&*backend, Path::new(&p2), &opts, &shared.cancel)
                        })
                        .await
                        .unwrap_or_else(|e| Err(DlError::Failed(format!("background task failed: {e}"))));
                        (path, size, r)
                    }
                })
                .buffer_unordered(opts.concurrency.max(1));
            while let Some((path, size, r)) = stream.next().await {
                match r {
                    Ok(_) => {
                        // Record the real stat so later stages treat it as a normal local file.
                        match found_row_now(Path::new(&path)) {
                            Some(row) => {
                                self.store.files().upsert_found(&row)?;
                                tally.bytes.fetch_add(size, Ordering::Relaxed);
                                downloaded.push(path.clone());
                            }
                            None => summary.failures.push(IcloudFailure {
                                path: path.clone(),
                                error: "the file disappeared after downloading".into(),
                            }),
                        }
                    }
                    Err(DlError::Cancelled) => summary.cancelled = true,
                    Err(DlError::Timeout) => summary.failures.push(IcloudFailure {
                        path: path.clone(),
                        error: format!("download did not finish within {} s", opts.timeout.as_secs()),
                    }),
                    Err(DlError::Failed(m)) => summary.failures.push(IcloudFailure { path: path.clone(), error: m }),
                }
                let done = tally.done.fetch_add(1, Ordering::Relaxed) + 1;
                emit(ev("download", done, total, Some(base_name(&path))));
            }
        }
        summary.downloaded = downloaded.len();
        if self.cancelled() {
            summary.cancelled = true;
        }
        if downloaded.is_empty() || summary.cancelled {
            changed();
            return Ok(summary);
        }

        // ---- the normal stages: hash, inspect, metadata
        let run_opts = RunOptions::default();
        let mut report = Report::default();
        let rep = {
            let (emit, ev) = (emit.clone(), ev.clone());
            let changed = changed.clone();
            Reporter::new(
                self.shared.clone(),
                move |p| emit(ev(p.stage.as_str(), p.done, p.total, p.message)),
                move || changed(),
            )
        };
        self.stage_hash(&run_opts, &rep, &mut report).await?;
        if !self.cancelled() {
            self.stage_inspect(&run_opts, &rep, &mut report).await?;
        }
        if !self.cancelled() {
            self.stage_ocr(&run_opts, &rep, &mut report).await?;
            self.stage_front(&run_opts, &rep, &mut report).await?;
        }
        if !self.cancelled() {
            self.stage_metadata(&run_opts, &rep, &mut report).await?;
        }
        if !self.cancelled() {
            self.stage_classify(&run_opts, &rep, &mut report).await?;
        }
        if !self.cancelled() {
            self.stage_extract(&run_opts, &rep, &mut report).await?;
        }

        // ---- copy papers into the library
        if !self.cancelled() {
            self.copy_stage(&downloaded, opts, &deps.judge, emit, &ev, &mut summary).await?;
        }

        // ---- index (after the copies so the new library files are part of their works)
        if !self.cancelled() {
            self.stage_index(&run_opts, &rep, &mut report).await?;
        }
        summary.cancelled = self.cancelled();
        changed();
        Ok(summary)
    }

    async fn copy_stage(
        &self,
        downloaded: &[String],
        opts: &DownloadOptions,
        judge: &Arc<dyn PaperJudge>,
        emit: &Emit,
        ev: &(impl Fn(&'static str, u64, u64, Option<String>) -> IcloudProgress + Clone),
        summary: &mut IcloudSummary,
    ) -> Result<()> {
        let root: PathBuf = self
            .store
            .library()
            .library_root()?
            .unwrap_or_else(|| home_dir().join("Papers"));
        summary.library_root = tildify(&root.to_string_lossy());
        let parsed = self.parsed_dir();
        let n = downloaded.len() as u64;
        emit(ev("copy", 0, n, None));
        for (i, path) in downloaded.iter().enumerate() {
            if self.cancelled() {
                break;
            }
            let (store, judge, parsed, root, p, min) = (
                self.store.clone(),
                judge.clone(),
                parsed.clone(),
                root.clone(),
                path.clone(),
                opts.min_paper_confidence,
            );
            let one = tokio::task::spawn_blocking(move || handle_one(&store, &*judge, &parsed, &root, &p, min))
                .await
                .map_err(join_err)?;
            summary.papers += one.paper as usize;
            summary.copied += one.copied as usize;
            summary.already_in_library += one.already as usize;
            if let Some(error) = one.error {
                summary.failures.push(IcloudFailure { path: path.clone(), error });
            }
            emit(ev("copy", i as u64 + 1, n, Some(base_name(path))));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icloud::backend::FileState;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Replays a script of states, then repeats the last one.
    struct Script {
        states: Mutex<VecDeque<FileState>>,
        last: FileState,
        started: AtomicBool,
    }

    impl Script {
        fn new(v: &[(bool, u64)]) -> Self {
            let states: VecDeque<FileState> = v.iter().map(|&(dataless, size)| FileState { dataless, size }).collect();
            Script { last: *states.back().unwrap(), states: Mutex::new(states), started: AtomicBool::new(false) }
        }
    }

    impl IcloudBackend for Script {
        fn start_download(&self, _: &Path) -> std::result::Result<(), String> {
            self.started.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn state(&self, _: &Path) -> std::result::Result<FileState, String> {
            Ok(self.states.lock().unwrap().pop_front().unwrap_or(self.last))
        }
    }

    fn fast() -> DownloadOptions {
        DownloadOptions { poll: Duration::from_millis(1), timeout: Duration::from_millis(100), ..Default::default() }
    }

    #[test]
    fn local_file_is_not_downloaded_again() {
        let b = Script::new(&[(false, 7)]);
        assert_eq!(wait_materialized(&b, Path::new("/x"), &fast(), &AtomicBool::new(false)), Ok(7));
        assert!(!b.started.load(Ordering::SeqCst));
    }

    #[test]
    fn waits_for_a_stable_size() {
        // placeholder, then a growing file, then stable at 30
        let b = Script::new(&[(true, 30), (true, 30), (false, 10), (false, 20), (false, 30), (false, 30)]);
        assert_eq!(wait_materialized(&b, Path::new("/x"), &fast(), &AtomicBool::new(false)), Ok(30));
        assert!(b.started.load(Ordering::SeqCst));
    }

    #[test]
    fn times_out_and_cancels() {
        let b = Script::new(&[(true, 30)]);
        assert_eq!(wait_materialized(&b, Path::new("/x"), &fast(), &AtomicBool::new(false)), Err(DlError::Timeout));
        assert_eq!(wait_materialized(&b, Path::new("/x"), &fast(), &AtomicBool::new(true)), Err(DlError::Cancelled));
    }
}
