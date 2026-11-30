//! Read side of the library (`docs/m1-ipc.md`): the DTOs the UI sees, plus the queries behind
//! the Tauri commands and CLI. `Library` also owns the search index handle and the
//! one-run-at-a-time guard of the pipeline.

use crate::{Error, Result};
use paperca_index::{Index, IndexError, SearchQuery};
use paperca_store::{ListQuery, SortKey, Store};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) const K_LAST_SCAN_AT: &str = "last_scan_at";
/// Protected folders found unreadable by the last scan's discovery.
pub(crate) const K_BLOCKED_FOLDERS: &str = "blocked_folders";

#[derive(Debug, Clone, Serialize)]
pub struct Page<T> {
    pub total: i64,
    pub items: Vec<T>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkSummary {
    pub id: i64,
    pub title: String,
    pub first_author: Option<String>,
    pub author_count: i64,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    pub has_abstract: bool,
    pub added_at: i64,
    pub file_count: i64,
    /// `journal-article`, `book`, `book-chapter`, `thesis`, … (Crossref's vocabulary, or the
    /// extract stage's for model-read works); `None` when unknown.
    pub work_type: Option<String>,
    /// Publisher (books).
    pub publisher: Option<String>,
}

impl From<paperca_store::WorkSummary> for WorkSummary {
    fn from(w: paperca_store::WorkSummary) -> Self {
        WorkSummary {
            id: w.id,
            title: w.title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "(untitled)".into()),
            first_author: w.first_author,
            author_count: w.author_count,
            year: w.year,
            venue: w.venue,
            doi: w.doi,
            has_abstract: w.has_abstract,
            added_at: w.added_at,
            file_count: w.file_count,
            work_type: w.work_type,
            publisher: w.publisher,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AuthorDto {
    pub display: String,
    pub orcid: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileDto {
    pub path: String,
    pub present: bool,
    pub size: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProvenanceDto {
    pub field: String,
    pub source: String,
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkDetail {
    #[serde(flatten)]
    pub summary: WorkSummary,
    pub authors: Vec<AuthorDto>,
    pub abstract_text: Option<String>,
    pub volume: Option<String>,
    pub issue: Option<String>,
    pub pages: Option<String>,
    pub arxiv_id: Option<String>,
    pub pmid: Option<String>,
    pub pmcid: Option<String>,
    pub oa_url: Option<String>,
    pub cited_by_count: Option<i64>,
    pub published_version_doi: Option<String>,
    /// Books: ISBN-13s, and the series the book belongs to.
    pub isbns: Vec<String>,
    pub series: Option<String>,
    pub verified: bool,
    pub files: Vec<FileDto>,
    pub provenance: Vec<ProvenanceDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub work: WorkSummary,
    pub score: f32,
    pub title_snippet: Option<String>,
    pub body_snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnresolvedPdf {
    pub sha256: String,
    pub path: String,
    pub page_count: Option<i64>,
    pub text_quality: Option<String>,
    pub pdf_title: Option<String>,
    pub reason: String,
    /// The local model's document type (`journal_article`, ..., `supplementary_material`).
    pub doc_type: Option<String>,
    /// `paper` | `not_paper` | `unsure`; None until judged.
    pub label: Option<String>,
    pub p_paper: Option<f64>,
    pub confidence: Option<f64>,
    /// `identifier` | `head` | `name` | `llm` (the extract stage said "not a paper").
    pub decided_by: Option<String>,
    /// The user's call (`paper` | `book`) while the file is still unresolved.
    pub user_verdict: Option<String>,
    /// `accepted` | `rejected` | `not_paper`, once the extract stage has written one.
    pub extract_outcome: Option<String>,
    pub extract_reason: Option<String>,
    /// `pending` | `resolved` | `unresolved` | `failed` | `skipped`.
    pub meta_state: String,
}

/// One file's user verdict, for the unresolved row and the plain-file reader tab.
#[derive(Debug, Clone, Serialize)]
pub struct FileVerdict {
    pub sha256: String,
    pub path: Option<String>,
    /// File name, for the tab title.
    pub name: String,
    /// `paper` | `book` | `not_paper`, or none after undo.
    pub verdict: Option<String>,
    /// Set once the file has become a work.
    pub work_id: Option<i64>,
    pub extract_outcome: Option<String>,
    pub extract_reason: Option<String>,
    pub meta_state: String,
    /// `good` | `poor` | `empty`, or none when the file could not be read.
    pub text_quality: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DupGroup {
    pub sha256: String,
    pub size: i64,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryStats {
    pub papers: i64,
    pub unresolved: i64,
    pub pdfs_seen: i64,
    pub dataless_skipped: i64,
    /// Of `papers`: books and book chapters.
    pub books: i64,
    /// Files in ~/Downloads the organizer has a proposal for (to move or to trash).
    pub organize_pending: i64,
    pub duplicate_groups: i64,
    pub wasted_bytes: i64,
    pub last_scan_at: Option<i64>,
    pub running: bool,
    /// What the running run is doing (`None` when idle).
    pub activity: Option<Activity>,
    /// Desktop/Documents/Downloads folders inside the scan roots that macOS
    /// privacy settings currently keep this app from reading.
    pub blocked_folders: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkSort {
    AddedDesc,
    YearDesc,
    TitleAsc,
}

impl WorkSort {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "added_desc" => Some(Self::AddedDesc),
            "year_desc" => Some(Self::YearDesc),
            "title_asc" => Some(Self::TitleAsc),
            _ => None,
        }
    }
}

/// The last progress of the running run and when it came. The library shows it for runs
/// that send no progress events, and says so when nothing has moved for a while.
#[derive(Debug, Clone, Serialize)]
pub struct Activity {
    #[serde(flatten)]
    pub progress: crate::Progress,
    /// Unix ms of the last progress report.
    pub updated_at: i64,
}

/// Shared state behind every clone of a [`Library`].
pub(crate) struct Shared {
    pub(crate) index: Mutex<Option<Arc<Index>>>,
    pub(crate) running: AtomicBool,
    pub(crate) cancel: AtomicBool,
    /// Woken by [`Library::cancel_run`], so a model call in flight stops at once instead of
    /// at the stage's next checkpoint (see `pipeline::wait_cancelled`).
    pub(crate) cancel_wake: tokio::sync::Notify,
    /// What the run is doing now, for the UI of runs that send no progress (the Downloads
    /// check): see [`Activity`].
    pub(crate) activity: Mutex<Option<Activity>>,
    pub(crate) icloud: Mutex<crate::icloud::Deps>,
    pub(crate) extract: Mutex<crate::extract::ExtractDeps>,
    pub(crate) vectors: Mutex<crate::vectors::VectorDeps>,
}

/// Cheap `Clone` handle: the store, the data directory and the search index.
#[derive(Clone)]
pub struct Library {
    pub(crate) store: Store,
    pub(crate) data_dir: PathBuf,
    pub(crate) shared: Arc<Shared>,
}

impl Library {
    pub fn new(store: Store, data_dir: PathBuf) -> Self {
        Library {
            store,
            data_dir,
            shared: Arc::new(Shared {
                index: Mutex::new(None),
                running: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                cancel_wake: tokio::sync::Notify::new(),
                activity: Mutex::new(None),
                icloud: Mutex::new(crate::icloud::Deps::default()),
                extract: Mutex::new(crate::extract::ExtractDeps::default()),
                vectors: Mutex::new(crate::vectors::VectorDeps::default()),
            }),
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn index_dir(&self) -> PathBuf {
        self.data_dir.join("index")
    }

    pub fn parsed_dir(&self) -> PathBuf {
        self.data_dir.join("parsed")
    }

    pub fn meta_cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache").join("meta")
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    /// Ask the running pipeline to stop at the next safe point. No-op when idle.
    pub fn cancel_run(&self) {
        if self.is_running() {
            self.shared.cancel.store(true, Ordering::SeqCst);
            self.shared.cancel_wake.notify_waiters();
        }
    }

    /// The shared search index, opened on first use. A version mismatch resets the index
    /// and marks every work for re-indexing (the next pipeline run rebuilds it from the DB).
    pub fn index(&self) -> Result<Arc<Index>> {
        let mut g = self.shared.index.lock().map_err(|_| Error::Msg("index lock poisoned".into()))?;
        if let Some(i) = g.as_ref() {
            return Ok(i.clone());
        }
        let dir = self.index_dir();
        let idx = match Index::open_or_create(&dir) {
            Ok(i) => i,
            Err(IndexError::NeedsRebuild { .. }) => {
                let i = Index::reset(&dir)?;
                self.store.pipeline().mark_all_dirty()?;
                i
            }
            Err(e) => return Err(e.into()),
        };
        let idx = Arc::new(idx);
        *g = Some(idx.clone());
        Ok(idx)
    }

    pub fn stats(&self) -> Result<LibraryStats> {
        let c = self.store.pipeline().counts()?;
        let groups = self.store.blobs().duplicate_groups()?;
        let last_scan_at: Option<i64> = self.store.settings().get(K_LAST_SCAN_AT)?;
        Ok(LibraryStats {
            papers: c.papers,
            unresolved: c.unresolved,
            pdfs_seen: c.pdfs_seen,
            dataless_skipped: c.dataless_skipped,
            books: c.books,
            organize_pending: self.organize_plan().map(|p| p.items.len() as i64).unwrap_or(0),
            duplicate_groups: groups.len() as i64,
            wasted_bytes: groups.iter().map(|g| g.wasted_bytes()).sum(),
            last_scan_at,
            running: self.is_running(),
            activity: if self.is_running() { self.shared.activity.lock().ok().and_then(|a| a.clone()) } else { None },
            // Read what the last scan saw; probing here could raise a macOS
            // access prompt and stall the UI until it is answered.
            blocked_folders: self.store.settings().get(K_BLOCKED_FOLDERS)?.unwrap_or_default(),
        })
    }

    /// `books_only`: just books and book chapters (the sidebar's 「书」).
    pub fn list_works(&self, offset: i64, limit: i64, sort: WorkSort, books_only: bool) -> Result<Page<WorkSummary>> {
        let page = self.store.works().list(&ListQuery {
            offset,
            limit,
            sort: match sort {
                WorkSort::AddedDesc => SortKey::AddedDesc,
                WorkSort::YearDesc => SortKey::YearDesc,
                WorkSort::TitleAsc => SortKey::TitleAsc,
            },
            year_from: None,
            year_to: None,
            books_only,
        })?;
        Ok(Page {
            total: page.total,
            items: page.items.into_iter().map(Into::into).collect(),
        })
    }

    pub fn search(
        &self,
        text: &str,
        year_from: Option<i32>,
        year_to: Option<i32>,
        offset: i64,
        limit: i64,
    ) -> Result<Page<SearchHit>> {
        let index = self.index()?;
        let res = index.search(&SearchQuery {
            text: text.to_string(),
            year_from,
            year_to,
            limit: limit.clamp(0, 500) as usize,
            offset: offset.max(0) as usize,
        })?;
        let ids: Vec<i64> = res.hits.iter().map(|h| h.work_id).collect();
        let mut by_id: std::collections::HashMap<i64, WorkSummary> = self
            .store
            .works()
            .summaries(&ids)?
            .into_iter()
            .map(|w| (w.id, w.into()))
            .collect();
        let items = res
            .hits
            .into_iter()
            .filter_map(|h| {
                by_id.remove(&h.work_id).map(|work| SearchHit {
                    work,
                    score: h.score,
                    title_snippet: h.title_snippet,
                    body_snippet: h.body_snippet,
                })
            })
            .collect();
        Ok(Page {
            total: res.total as i64,
            items,
        })
    }

    pub fn get_work(&self, id: i64) -> Result<WorkDetail> {
        let d = self
            .store
            .works()
            .get(id)?
            .ok_or_else(|| Error::Msg(format!("work {id} not found")))?;
        let summary = self
            .store
            .works()
            .summaries(&[id])?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Msg(format!("work {id} not found")))?;
        let files = d
            .blobs
            .iter()
            .flat_map(|b| {
                b.files.iter().map(|f| FileDto {
                    path: f.path.clone(),
                    present: f.state == "present",
                    size: f.size,
                    sha256: b.sha256.clone(),
                })
            })
            .collect();
        let authors = d
            .authors
            .iter()
            .map(|a| AuthorDto {
                display: a.display_name.clone(),
                orcid: a.orcid.clone(),
            })
            .collect();
        // One row per (field, source); `referenced_openalex_ids` is bulk data, not shown.
        let provenance = d
            .provenance
            .iter()
            .filter(|p| p.field != "referenced_openalex_ids")
            .map(|p| ProvenanceDto {
                field: p.field.clone(),
                source: p.source.clone(),
                confidence: p.confidence,
            })
            .collect();
        let m = d.meta;
        Ok(WorkDetail {
            summary: summary.into(),
            authors,
            abstract_text: m.abstract_text,
            volume: m.volume,
            issue: m.issue,
            pages: m.pages,
            arxiv_id: m.arxiv_id,
            pmid: m.pmid,
            pmcid: m.pmcid,
            oa_url: m.oa_url,
            cited_by_count: m.cited_by_count,
            isbns: m.isbns,
            series: m.series,
            published_version_doi: d.published_version_doi,
            verified: d.verified,
            files,
            provenance,
        })
    }

    /// Unresolved PDFs, one group (`likely` | `unsure` | `not_paper` | `supplement`) or all.
    /// Within a group the likeliest paper comes first.
    pub fn list_unresolved(
        &self,
        offset: i64,
        limit: i64,
        group: Option<paperca_store::UnresolvedGroup>,
    ) -> Result<Page<UnresolvedPdf>> {
        let (total, rows) = self.store.pipeline().unresolved_in(offset, limit, group)?;
        Ok(Page {
            total,
            items: rows
                .into_iter()
                .map(|r| UnresolvedPdf {
                    sha256: r.sha256,
                    path: r.path,
                    page_count: r.page_count,
                    text_quality: r.text_quality,
                    pdf_title: r.pdf_title,
                    reason: r.reason,
                    doc_type: r.doc_type,
                    label: r.label,
                    p_paper: r.p_paper,
                    confidence: r.confidence,
                    decided_by: r.decided_by,
                    user_verdict: r.user_verdict,
                    extract_outcome: r.extract_outcome,
                    extract_reason: r.extract_reason,
                    meta_state: r.meta_state,
                })
                .collect(),
        })
    }

    /// Exact-content duplicates, most wasted bytes first.
    pub fn list_duplicates(&self) -> Result<Vec<DupGroup>> {
        Ok(self
            .store
            .blobs()
            .duplicate_groups()?
            .into_iter()
            .map(|g| DupGroup {
                sha256: g.sha,
                size: g.size,
                paths: g.paths,
            })
            .collect())
    }

    /// Per-page text `(pdf page number, text)` of work `id`, 1-based, in page order.
    /// Reads the pipeline's cache (`parsed/<sha>/pages.jsonl`) of the primary blob (else of any
    /// linked blob that has one); without a cache, extracts from a present file and caches it.
    /// Blocking (extraction can take seconds). A scan without a text layer yields blank pages.
    pub fn page_texts(&self, id: i64) -> Result<Vec<(u32, String)>> {
        let d = self
            .store
            .works()
            .get(id)?
            .ok_or_else(|| Error::Msg(format!("work {id} not found")))?;
        let mut blobs: Vec<&paperca_store::WorkBlob> = d.blobs.iter().collect();
        blobs.sort_by_key(|b| !b.is_primary);
        let parsed = self.parsed_dir();
        for b in &blobs {
            if let Some(p) = crate::pipeline::cached_pages(&parsed, &b.sha256) {
                return Ok(p);
            }
        }
        let mut last_err = None;
        for b in &blobs {
            for f in b.files.iter().filter(|f| f.state == "present") {
                match crate::pipeline::extract_and_cache(&parsed, &b.sha256, Path::new(&f.path)) {
                    Ok(p) => return Ok(p),
                    Err(e) => last_err = Some(e),
                }
            }
        }
        Err(Error::Msg(match last_err {
            Some(e) => format!("text extraction failed: {e}"),
            None => format!("work {id} has no readable local file"),
        }))
    }

    /// Pictures (PNG, long side up to `long_side` px, each within `max_bytes` where the page
    /// allows) of pages of one of the work's PDFs, in the order asked: `(page, png)`. `sha` (a
    /// full hash or a prefix of at least 8 characters) picks one of the work's files; without
    /// it the primary file is used. Err with a reason when no such file is readable here or a
    /// page cannot be drawn.
    pub fn render_pages(&self, id: i64, sha: Option<&str>, pages: &[u32], long_side: u32, max_bytes: usize) -> Result<Vec<(u32, Vec<u8>)>> {
        let d = self
            .store
            .works()
            .get(id)?
            .ok_or_else(|| Error::Msg(format!("work {id} not found")))?;
        let mut blobs: Vec<&paperca_store::WorkBlob> = d.blobs.iter().collect();
        blobs.sort_by_key(|b| !b.is_primary);
        if let Some(want) = sha.map(str::trim).filter(|s| !s.is_empty()) {
            let want = want.to_lowercase();
            blobs.retain(|b| want.len() >= 8 && b.sha256.starts_with(&want));
            if blobs.is_empty() {
                return Err(Error::Msg(format!("work {id} has no file with sha {want}")));
            }
        }
        let path = blobs
            .iter()
            .flat_map(|b| b.files.iter())
            .find(|f| f.state == "present" && Path::new(&f.path).exists())
            .map(|f| f.path.clone())
            .ok_or_else(|| Error::Msg(format!("work {id} has no readable local file")))?;
        pages
            .iter()
            .map(|&n| {
                paperca_pdf::page_png_within(Path::new(&path), n, long_side, max_bytes, long_side / 2)
                    .map(|png| (n, png))
                    .map_err(|e| Error::Msg(format!("cannot draw page {n}: {e}")))
            })
            .collect()
    }

    /// A present, locally readable file of blob `sha`, if any (the in-app reader's lookup).
    pub fn blob_path(&self, sha: &str) -> Result<Option<String>> {
        Ok(self.store.pipeline().blob_path(sha)?)
    }

    /// Err unless `path` is a row in `files`. Gate for open / reveal.
    pub fn check_known_path(&self, path: &str) -> Result<()> {
        if self.store.pipeline().is_known_path(path)? {
            Ok(())
        } else {
            Err(Error::Msg("path is not a known library file".into()))
        }
    }

    fn verdict_of(&self, sha: &str, st: paperca_store::UserFileState) -> FileVerdict {
        let name = st
            .path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| sha.to_string());
        FileVerdict {
            sha256: sha.to_string(),
            path: st.path,
            name,
            verdict: st.verdict,
            work_id: st.work_id,
            extract_outcome: st.extract_outcome,
            extract_reason: st.extract_reason,
            meta_state: st.meta_state,
            text_quality: st.text_quality,
        }
    }

    /// The user's decision for `sha`, if the blob exists.
    pub fn file_verdict(&self, sha: &str) -> Result<Option<FileVerdict>> {
        Ok(self.store.pipeline().user_file_state(sha)?.map(|st| self.verdict_of(sha, st)))
    }

    /// Record 是论文 / 是书 / 不是论文. Does not start the pipeline; the caller does, for
    /// `paper` and `book`, so one click does not have to wait for the run.
    pub fn set_file_verdict(&self, sha: &str, verdict: &str) -> Result<FileVerdict> {
        let verdict = match verdict {
            "paper" | "book" | "not_paper" => verdict,
            _ => return Err(Error::Msg("只能标成论文、书，或不是论文".into())),
        };
        if !self.store.pipeline().set_user_verdict(sha, verdict)? {
            return Err(Error::Msg("没有这个文件".into()));
        }
        self.file_verdict(sha)?.ok_or_else(|| Error::Msg("没有这个文件".into()))
    }

    /// Undo a user decision. A work already made from the file is left as it is.
    pub fn clear_file_verdict(&self, sha: &str) -> Result<FileVerdict> {
        if self.store.pipeline().user_file_state(sha)?.is_none() {
            return Err(Error::Msg("没有这个文件".into()));
        }
        self.store.pipeline().clear_user_verdict(sha)?;
        self.file_verdict(sha)?.ok_or_else(|| Error::Msg("没有这个文件".into()))
    }

    /// 「不是论文」 for a work in the library: it leaves the library and the search, its files
    /// are never judged again. The files stay where they are.
    pub fn dismiss_work(&self, id: i64) -> Result<()> {
        if !self.store.pipeline().dismiss_work(id)? {
            return Err(Error::Msg("论文库里没有这篇".into()));
        }
        self.prune_figures_in_background();
        self.drop_from_index(id)
    }

    /// A work that came out wrong: forget it so its files are looked up and read again.
    /// `false` when the user has touched it or a file of it was resolved by an identifier.
    pub fn release_work(&self, id: i64) -> Result<bool> {
        let ok = self.store.pipeline().release_work(id)?;
        if ok {
            self.drop_from_index(id)?;
        }
        Ok(ok)
    }

    fn drop_from_index(&self, id: i64) -> Result<()> {
        let index = self.index()?;
        let mut w = index.writer()?;
        w.delete(id)?;
        w.commit()?;
        Ok(())
    }
}
