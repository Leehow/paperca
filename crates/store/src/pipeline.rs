//! Pipeline state repository: which blob / work still needs which stage (DESIGN §6, §12).
//!
//! Every stage records its outcome here, so a rerun selects only unfinished work. Network
//! failures stay retryable (`meta_state = 'failed'`); deterministic outcomes do not.

use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};

/// A blob that has not been inspected yet, with the present files that hold its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectTask {
    pub sha256: String,
    pub size: i64,
    /// `(path, where_from)` of present, non-placeholder files, oldest first.
    pub files: Vec<(String, Option<String>)>,
}

/// What `paperca_pdf::inspect` learned about a blob.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectRecord {
    pub page_count: i64,
    pub pdf_kind: String,
    /// `good` | `poor` | `empty`.
    pub text_quality: String,
    pub pdf_title: Option<String>,
    pub identifiers_json: String,
    pub pdf_info_json: String,
    pub has_identifiers: bool,
    /// 1-indexed pages pdf-inspector says need OCR, as a JSON array.
    pub ocr_pages_json: Option<String>,
}

/// A blob with identifiers whose metadata lookup is outstanding.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolveTask {
    pub sha256: String,
    pub identifiers_json: String,
    pub pdf_title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaOutcome {
    Resolved,
    /// Definitive: no record, or the record is not this PDF. Not retried.
    Unresolved,
    /// Network or server error. Retried on the next run.
    Failed,
}

impl MetaOutcome {
    fn as_str(self) -> &'static str {
        match self {
            MetaOutcome::Resolved => "resolved",
            MetaOutcome::Unresolved => "unresolved",
            MetaOutcome::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnresolvedRow {
    pub sha256: String,
    pub path: String,
    pub page_count: Option<i64>,
    pub text_quality: Option<String>,
    pub pdf_title: Option<String>,
    /// `no identifier` | `lookup failed` | `title mismatch` | `unreadable`.
    pub reason: String,
    /// The model's document type (`journal_article`, ..., `supplementary_material`), if judged.
    pub doc_type: Option<String>,
    /// `paper` | `not_paper` | `unsure`, if judged.
    pub label: Option<String>,
    pub p_paper: Option<f64>,
    pub confidence: Option<f64>,
    /// `identifier` | `head` | `name` | `llm` (the extract stage said "not a paper").
    pub decided_by: Option<String>,
    /// The user's own call (`paper` | `book`), when they made one and the file is still unresolved.
    pub user_verdict: Option<String>,
    /// Extract outcome, when the extract stage has written one (`accepted` | `rejected` | `not_paper`).
    pub extract_outcome: Option<String>,
    pub extract_reason: Option<String>,
    /// `pending` | `resolved` | `unresolved` | `failed` | `skipped`.
    pub meta_state: String,
}

/// The groups of the unresolved list, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedGroup {
    /// Judged a paper (by identifier or content).
    Likely,
    /// Unsure, or not judged yet.
    Unsure,
    NotPaper,
    /// Supplementary material of a paper.
    Supplement,
}

impl UnresolvedGroup {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "likely" => Some(Self::Likely),
            "unsure" => Some(Self::Unsure),
            "not_paper" => Some(Self::NotPaper),
            "supplement" => Some(Self::Supplement),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Likely => "likely",
            Self::Unsure => "unsure",
            Self::NotPaper => "not_paper",
            Self::Supplement => "supplement",
        }
    }
}

/// An unresolved blob waiting for the classify stage, with the files that hold it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifyTask {
    pub sha256: String,
    pub size: i64,
    pub pdf_title: Option<String>,
    /// `(path, where_from)` of present, non-placeholder files, oldest first.
    pub files: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClassifyRecord {
    /// `paper` | `not_paper` | `unsure`
    pub label: String,
    pub p_paper: f64,
    pub confidence: f64,
    /// `identifier` | `head` | `name`
    pub decided_by: String,
    /// The model's document type when the first page was judged.
    pub doc_type: Option<String>,
    pub version: String,
}

/// An unresolved blob the local judge could only see by name and left unsure (it has no
/// readable text): the `bulk` model judges it from the name, folder, size and page count.
#[derive(Debug, Clone, PartialEq)]
pub struct NameTask {
    pub sha256: String,
    pub path: String,
    pub size: i64,
    pub page_count: Option<i64>,
}

/// An unresolved blob the extract stage should read (DESIGN §6.5 rows 4-5).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractTask {
    pub sha256: String,
    /// `(path, where_from)` of present, non-placeholder files, oldest first.
    pub files: Vec<(String, Option<String>)>,
    /// The classify verdict that made it a candidate (`paper` | `unsure`).
    pub classify_label: Option<String>,
    pub classify_p: Option<f64>,
    /// The local judge called it a scholarly book, or the user said it is a book.
    pub book: bool,
    /// The user's verdict (`paper` | `book`) when that is why this blob is a candidate.
    pub user_verdict: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractOutcome {
    /// A work was created from the answer (or found by title).
    Accepted,
    /// The answer failed the grounding checks; no work.
    Rejected,
    /// The LLM said it is not a scholarly work (or is supplementary material).
    NotPaper,
}

impl ExtractOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ExtractOutcome::Accepted => "accepted",
            ExtractOutcome::Rejected => "rejected",
            ExtractOutcome::NotPaper => "not_paper",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractRecord {
    pub version: String,
    pub outcome: ExtractOutcome,
    /// Why it was rejected / what was decided (free text, diagnostics).
    pub reason: Option<String>,
    /// The LLM's document type; written to `blobs.doc_type` unless the outcome is `Rejected`.
    pub doc_type: Option<String>,
    /// p_paper shown in the unresolved list for a `NotPaper` verdict.
    pub p_paper: Option<f64>,
    /// The validated answer as JSON.
    pub answer_json: Option<String>,
    /// For `Accepted`: the work's title was found in the PDF text.
    pub verified: bool,
}

/// An inspected blob whose first pages have no usable text layer (stage `ocr`).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrTask {
    pub sha256: String,
    pub page_count: Option<i64>,
    /// `good` | `poor` | `empty` (of the head pages, before OCR).
    pub text_quality: Option<String>,
    /// 1-indexed pages pdf-inspector flagged, if known (JSON array).
    pub ocr_pages_json: Option<String>,
    /// `(path, where_from)` of present, non-placeholder files, oldest first.
    pub files: Vec<(String, Option<String>)>,
}

/// A long inspected document whose front matter was not read at the current version
/// (stage `front`).
#[derive(Debug, Clone, PartialEq)]
pub struct FrontTask {
    pub sha256: String,
    pub page_count: i64,
    pub identifiers_json: Option<String>,
    /// `(path, where_from)` of present, non-placeholder files, oldest first.
    pub files: Vec<(String, Option<String>)>,
}

/// What the stage `front` read.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontRecord {
    pub version: String,
    /// `text` | `no_text` | `failed`
    pub outcome: String,
    /// The blob's identifiers with those of the front matter added, when any were added.
    pub identifiers_json: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrOutcome {
    /// OCR text replaced at least one head page.
    Text,
    /// OCR read nothing usable.
    NoText,
    /// The file could not be rendered.
    Failed,
}

impl OcrOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            OcrOutcome::Text => "text",
            OcrOutcome::NoText => "no_text",
            OcrOutcome::Failed => "failed",
        }
    }
}

/// The head re-measured with OCR text (outcome [`OcrOutcome::Text`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrHead {
    /// `good` | `poor` | `empty`.
    pub text_quality: String,
    pub identifiers_json: String,
    pub has_identifiers: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrRecord {
    pub version: String,
    pub outcome: OcrOutcome,
    pub detail: Option<String>,
    pub ms: i64,
    /// Set exactly when `outcome` is `Text`.
    pub head: Option<OcrHead>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryCounts {
    pub papers: i64,
    pub unresolved: i64,
    pub pdfs_seen: i64,
    pub dataless_skipped: i64,
    /// Of `papers`: books and book chapters.
    pub books: i64,
}

pub struct Pipeline<'a> {
    pub(crate) store: &'a Store,
}

/// `decisions.kind` of the user's "是论文 / 是书 / 不是论文" (table from migration 1).
pub const USER_VERDICT_KIND: &str = "user_verdict";

/// The user's verdict for blob `b`, or NULL. `paper` | `book` | `not_paper`.
const USER_VERDICT_SQL: &str =
    "(SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict')";

/// A user verdict is final: the classify stage does not ask again (a rescan must not overwrite it).
const NO_USER_VERDICT: &str =
    "NOT EXISTS (SELECT 1 FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict')";

/// The user said this is not a paper. A later scan must not look it up, OCR it (a new text
/// layer would send it back to metadata) or read front matter into the metadata queue.
const NOT_DISMISSED: &str =
    "COALESCE((SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict'), '') != 'not_paper'";

/// Blobs that are not papers yet: inspected (or unreadable) but with no work, and still on disk.
/// A file the user called a paper or a book counts while it is being processed (its metadata
/// may be pending again); one the user called "不是论文" stays out, including after a rescan.
const UNRESOLVED_WHERE: &str = "b.work_id IS NULL \
    AND (b.inspect_state = 'failed' OR b.meta_state IN ('skipped','unresolved','failed') \
         OR (SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict') IN ('paper','book')) \
    AND EXISTS (SELECT 1 FROM files f WHERE f.blob_sha = b.sha256 AND f.state = 'present') \
    AND COALESCE((SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict'), '') != 'not_paper'";

/// An LLM "not a paper" verdict (stage `extract`) overrides the local classify verdict.
const LLM_SAID_NO: &str = "b.extract_outcome = 'not_paper'";

/// Which list group a blob belongs to (see [`UnresolvedGroup`]).
/// A file the user called a paper or a book stays in "likely" so the result of that decision is visible.
const GROUP_EXPR: &str = "CASE \
    WHEN (SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict') IN ('paper','book') THEN 'likely' \
    WHEN (b.classify_by IS NOT NULL OR b.extract_outcome = 'not_paper') \
      AND b.doc_type = 'supplementary_material' THEN 'supplement' \
    WHEN b.extract_outcome = 'not_paper' THEN 'not_paper' \
    WHEN b.classify_label = 'paper' THEN 'likely' \
    WHEN b.classify_label = 'not_paper' THEN 'not_paper' ELSE 'unsure' END";

/// Label, p_paper, confidence, decided_by as listed: the LLM's verdict when it has one.
fn verdict_cols() -> String {
    format!(
        "CASE WHEN {LLM_SAID_NO} THEN 'not_paper' ELSE b.classify_label END, \
         CASE WHEN {LLM_SAID_NO} THEN b.extract_p ELSE b.classify_p END AS pp, \
         CASE WHEN {LLM_SAID_NO} THEN NULL ELSE b.classify_conf END, \
         CASE WHEN {LLM_SAID_NO} THEN 'llm' ELSE b.classify_by END"
    )
}

const REASON_EXPR: &str = "CASE WHEN b.inspect_state='failed' THEN 'unreadable' \
    ELSE COALESCE(b.meta_reason, 'lookup failed') END";

impl Pipeline<'_> {
    /// Blobs awaiting inspection that still have a readable present file.
    pub fn inspect_queue(&self) -> Result<Vec<InspectTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT b.sha256, b.size, f.path, f.where_from FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state = 'present' AND f.dataless = 0 \
                 WHERE b.inspect_state = 'pending' ORDER BY b.sha256, f.id",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            let mut out: Vec<InspectTask> = Vec::new();
            for row in rows {
                let (sha, size, path, wf) = row?;
                match out.last_mut() {
                    Some(t) if t.sha256 == sha => t.files.push((path, wf)),
                    _ => out.push(InspectTask {
                        sha256: sha,
                        size,
                        files: vec![(path, wf)],
                    }),
                }
            }
            Ok(out)
        })
    }

    /// Record a successful inspection. Blobs with identifiers wait for a lookup; the rest
    /// are final (`skipped` / `no identifier`) until the user or a later milestone acts.
    pub fn mark_inspected(&self, sha: &str, r: &InspectRecord) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET inspect_state='done', inspect_error=NULL, page_count=?2, \
                 pdf_kind=?3, text_quality=?4, pdf_title=?5, identifiers_json=?6, \
                 pdf_info_json=?7, ocr_pages_json=?9, ocr_version=NULL, ocr_outcome=NULL, \
                 meta_state=CASE WHEN ?8 THEN 'pending' ELSE 'skipped' END, \
                 meta_reason=CASE WHEN ?8 THEN NULL ELSE 'no identifier' END \
                 WHERE sha256=?1",
                params![
                    sha,
                    r.page_count,
                    r.pdf_kind,
                    r.text_quality,
                    r.pdf_title,
                    r.identifiers_json,
                    r.pdf_info_json,
                    r.has_identifiers,
                    r.ocr_pages_json
                ],
            )?;
            Ok(())
        })
    }

    /// The PDF cannot be parsed. Deterministic for fixed content, so not retried.
    pub fn mark_inspect_failed(&self, sha: &str, error: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET inspect_state='failed', inspect_error=?2, meta_state='skipped', \
                 meta_reason='unreadable' WHERE sha256=?1",
                params![sha, error],
            )?;
            Ok(())
        })
    }

    pub fn resolve_queue(&self) -> Result<Vec<ResolveTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, b.identifiers_json, b.pdf_title FROM blobs b \
                 WHERE b.inspect_state='done' AND b.meta_state IN ('pending','failed') \
                 AND {NOT_DISMISSED} \
                 AND b.identifiers_json IS NOT NULL \
                 AND EXISTS (SELECT 1 FROM files f WHERE f.blob_sha=b.sha256 AND f.state='present') \
                 ORDER BY b.sha256"
            ))?;
            Ok(st
                .query_map([], |r| {
                    Ok(ResolveTask {
                        sha256: r.get(0)?,
                        identifiers_json: r.get(1)?,
                        pdf_title: r.get(2)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Send blobs whose records were rejected as `title mismatch` back to the metadata queue
    /// (the title matcher changed). Returns how many.
    pub fn requeue_title_mismatches(&self) -> Result<usize> {
        self.store.with_conn(|c| {
            Ok(c.execute(
                "UPDATE blobs SET meta_state='pending' \
                 WHERE meta_state='unresolved' AND meta_reason='title mismatch'",
                [],
            )?)
        })
    }

    /// Record a lookup outcome. `reason` uses the IPC vocabulary (`lookup failed`,
    /// `title mismatch`); `detail` is free text for diagnostics.
    pub fn set_meta_outcome(
        &self,
        sha: &str,
        outcome: MetaOutcome,
        reason: Option<&str>,
        detail: Option<&str>,
        verified: bool,
    ) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET meta_state=?2, meta_reason=?3, meta_detail=?4, meta_verified=?5, \
                 meta_attempts = meta_attempts + 1 WHERE sha256=?1",
                params![sha, outcome.as_str(), reason, detail, verified],
            )?;
            Ok(())
        })
    }

    pub fn set_text_state(&self, sha: &str, state: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET text_state=?2 WHERE sha256=?1",
                params![sha, state],
            )?;
            Ok(())
        })
    }

    /// Works changed since they were last indexed.
    pub fn dirty_works(&self) -> Result<Vec<i64>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT id FROM works WHERE index_dirty = 1 ORDER BY id")?;
            Ok(st
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn mark_indexed(&self, ids: &[i64]) -> Result<()> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            {
                let mut st = tx.prepare("UPDATE works SET index_dirty = 0 WHERE id = ?1")?;
                for id in ids {
                    st.execute([id])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// The search index was lost or rebuilt: every work must be written to it again.
    /// These works need indexing again (their files moved).
    pub fn mark_works_dirty(&self, ids: &[i64]) -> Result<()> {
        self.store.with_conn(|c| {
            for id in ids {
                c.execute("UPDATE works SET index_dirty = 1 WHERE id = ?1", [id])?;
            }
            Ok(())
        })
    }

    pub fn mark_all_dirty(&self) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("UPDATE works SET index_dirty = 1", [])?;
            Ok(())
        })
    }

    pub fn unresolved(&self, offset: i64, limit: i64) -> Result<(i64, Vec<UnresolvedRow>)> {
        self.unresolved_in(offset, limit, None)
    }

    /// Unresolved blobs, optionally one group only. Within a group the likeliest paper comes
    /// first (`p_paper` descending), then by path.
    pub fn unresolved_in(
        &self,
        offset: i64,
        limit: i64,
        group: Option<UnresolvedGroup>,
    ) -> Result<(i64, Vec<UnresolvedRow>)> {
        let filter = match group {
            Some(g) => format!("AND {GROUP_EXPR} = '{}'", g.as_str()),
            None => String::new(),
        };
        self.store.with_conn(|c| {
            let total: i64 = c.query_row(
                &format!("SELECT COUNT(*) FROM blobs b WHERE {UNRESOLVED_WHERE} {filter}"),
                [],
                |r| r.get(0),
            )?;
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, \
                   (SELECT MIN(f.path) FROM files f WHERE f.blob_sha = b.sha256 AND f.state='present') AS p, \
                   b.page_count, b.text_quality, b.pdf_title, {REASON_EXPR}, \
                   b.doc_type, {verdict}, \
                   {USER_VERDICT_SQL}, b.extract_outcome, b.extract_reason, b.meta_state \
                 FROM blobs b WHERE {UNRESOLVED_WHERE} {filter} \
                 ORDER BY pp IS NULL, pp DESC, p, b.sha256 LIMIT ?1 OFFSET ?2",
                verdict = verdict_cols()
            ))?;
            let items = st
                .query_map(params![limit.max(0), offset.max(0)], |r| {
                    Ok(UnresolvedRow {
                        sha256: r.get(0)?,
                        path: r.get(1)?,
                        page_count: r.get(2)?,
                        text_quality: r.get(3)?,
                        pdf_title: r.get(4)?,
                        reason: r.get(5)?,
                        doc_type: r.get(6)?,
                        label: r.get(7)?,
                        p_paper: r.get(8)?,
                        confidence: r.get(9)?,
                        decided_by: r.get(10)?,
                        user_verdict: r.get(11)?,
                        extract_outcome: r.get(12)?,
                        extract_reason: r.get(13)?,
                        meta_state: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok((total, items))
        })
    }

    /// Unresolved blobs the classify stage has not judged with `version` yet.
    pub fn classify_queue(&self, version: &str) -> Result<Vec<ClassifyTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, b.size, b.pdf_title, f.path, f.where_from FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state = 'present' AND f.dataless = 0 \
                 WHERE {UNRESOLVED_WHERE} AND (b.classify_version IS NULL OR b.classify_version != ?1) \
                 AND {NO_USER_VERDICT} \
                 ORDER BY b.sha256, f.id"
            ))?;
            let rows = st.query_map([version], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let mut out: Vec<ClassifyTask> = Vec::new();
            for row in rows {
                let (sha, size, title, path, wf) = row?;
                match out.last_mut() {
                    Some(t) if t.sha256 == sha => t.files.push((path, wf)),
                    _ => out.push(ClassifyTask { sha256: sha, size, pdf_title: title, files: vec![(path, wf)] }),
                }
            }
            Ok(out)
        })
    }

    /// Store the verdict of the classify stage (and the model's document type, if any).
    pub fn set_classification(&self, sha: &str, r: &ClassifyRecord) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET classify_label=?2, classify_p=?3, classify_conf=?4, classify_by=?5, \
                 classify_version=?6, classify_at=?7, \
                 doc_type=COALESCE(?8, doc_type), doc_type_conf=CASE WHEN ?8 IS NULL THEN doc_type_conf ELSE ?4 END, \
                 doc_type_source=CASE WHEN ?8 IS NULL THEN doc_type_source ELSE 'llm' END \
                 WHERE sha256=?1",
                params![
                    sha,
                    r.label,
                    r.p_paper,
                    r.confidence,
                    r.decided_by,
                    r.version,
                    crate::icloud::now_ms(),
                    r.doc_type
                ],
            )?;
            Ok(())
        })
    }

    /// Unresolved blobs per list group and decision source (`identifier` | `head` | `name` |
    /// `llm` | `none` for blobs not judged yet): diagnostics for the CLI report.
    pub fn unresolved_by_group(&self) -> Result<Vec<(String, String, i64)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {GROUP_EXPR} AS g, \
                   CASE WHEN {LLM_SAID_NO} THEN 'llm' ELSE COALESCE(b.classify_by, 'none') END, \
                   COUNT(*) FROM blobs b \
                 WHERE {UNRESOLVED_WHERE} GROUP BY 1, 2 ORDER BY 1, 2"
            ))?;
            Ok(st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Unresolved blobs the extract stage should read with `version`: the classify stage called
    /// them a paper, or unsure from the first page with `p_paper >= unsure_min_p`; a text layer
    /// exists; and they were not read with this version yet. Likeliest first.
    pub fn extract_queue(&self, version: &str, unsure_min_p: Option<f64>) -> Result<Vec<ExtractTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, b.classify_label, b.classify_p, f.path, f.where_from, \
                        (b.book_label = 'scholarly' OR {USER_VERDICT_SQL} = 'book'), {USER_VERDICT_SQL} \
                 FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state = 'present' AND f.dataless = 0 \
                 WHERE {UNRESOLVED_WHERE} AND b.inspect_state = 'done' \
                 AND b.text_quality IN ('good','poor') \
                 AND (b.classify_label = 'paper' OR b.book_label = 'scholarly' \
                      OR (?2 IS NOT NULL AND b.classify_label = 'unsure' AND b.classify_by = 'head' AND b.classify_p >= ?2) \
                      OR {USER_VERDICT_SQL} IN ('paper','book')) \
                 AND (b.extract_version IS NULL OR b.extract_version != ?1) \
                 ORDER BY b.classify_p DESC, b.sha256, f.id"
            ))?;
            let rows = st.query_map(params![version, unsure_min_p], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<bool>>(5)?.unwrap_or(false),
                    r.get::<_, Option<String>>(6)?,
                ))
            })?;
            let mut out: Vec<ExtractTask> = Vec::new();
            for row in rows {
                let (sha, label, p, path, wf, book, user) = row?;
                match out.last_mut() {
                    Some(t) if t.sha256 == sha => t.files.push((path, wf)),
                    _ => out.push(ExtractTask {
                        sha256: sha,
                        files: vec![(path, wf)],
                        classify_label: label,
                        classify_p: p,
                        book,
                        user_verdict: user,
                    }),
                }
            }
            Ok(out)
        })
    }

    /// Forget model-only works so the extract stage reads their files again (the extractor
    /// improved). Only works whose every file was accepted from the model alone (`llm`) at an
    /// extractor version other than `version`, and that the user has not touched: no tags,
    /// notes, collections or locked fields. Their blobs become unresolved; returns the ids.
    /// (`IS`, not `=`: a blob resolved by an identifier has NULL extract columns, and
    /// `NOT (NULL = 'accepted')` is NULL, which would let its work through.)
    pub fn release_model_works(&self, version: &str) -> Result<Vec<i64>> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let ids: Vec<i64> = {
                let mut st = tx.prepare(
                    "SELECT w.id FROM works w \
                     WHERE EXISTS (SELECT 1 FROM blobs b WHERE b.work_id = w.id) \
                     AND NOT EXISTS (SELECT 1 FROM blobs b WHERE b.work_id = w.id AND NOT \
                         (b.extract_outcome IS 'accepted' AND b.extract_reason IS 'llm' \
                          AND b.extract_version IS NOT NULL AND b.extract_version != ?1)) \
                     AND NOT EXISTS (SELECT 1 FROM work_tags t WHERE t.work_id = w.id) \
                     AND NOT EXISTS (SELECT 1 FROM notes n WHERE n.work_id = w.id) \
                     AND NOT EXISTS (SELECT 1 FROM collection_items ci WHERE ci.work_id = w.id) \
                     AND NOT EXISTS (SELECT 1 FROM field_provenance p WHERE p.work_id = w.id AND p.locked = 1) \
                     ORDER BY w.id",
                )?;
                st.query_map([version], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
            };
            for id in &ids {
                release_in(&tx, *id)?;
            }
            tx.commit()?;
            Ok(ids)
        })
    }

    /// Forget one work read from the model or a title search (it came out wrong) so its files
    /// are looked up and read again. Refused when the user has tagged, noted, collected or
    /// edited it, or when a file of it was resolved by an identifier.
    pub fn release_work(&self, id: i64) -> Result<bool> {
        self.store.with_conn(|c| {
            let ok: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM blobs b WHERE b.work_id = ?1) \
                 AND NOT EXISTS (SELECT 1 FROM blobs b WHERE b.work_id = ?1 AND b.extract_outcome IS NOT 'accepted') \
                 AND NOT EXISTS (SELECT 1 FROM work_tags t WHERE t.work_id = ?1) \
                 AND NOT EXISTS (SELECT 1 FROM notes n WHERE n.work_id = ?1) \
                 AND NOT EXISTS (SELECT 1 FROM collection_items ci WHERE ci.work_id = ?1) \
                 AND NOT EXISTS (SELECT 1 FROM field_provenance p WHERE p.work_id = ?1 AND p.locked = 1)",
                [id],
                |r| r.get(0),
            )?;
            if !ok {
                return Ok(false);
            }
            let tx = c.unchecked_transaction()?;
            release_in(&tx, id)?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// 「不是论文」 for a work in the library: every file of it gets the user's `not_paper`
    /// (never judged or listed again), and the work is deleted. The files stay on disk.
    pub fn dismiss_work(&self, id: i64) -> Result<bool> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let n = tx.execute(
                "INSERT INTO decisions (sha256, kind, value, at) \
                 SELECT sha256, 'user_verdict', 'not_paper', ?2 FROM blobs WHERE work_id = ?1 \
                 ON CONFLICT(sha256, kind) DO UPDATE SET value = excluded.value, at = excluded.at",
                params![id, crate::icloud::now_ms()],
            )?;
            if n == 0 {
                return Ok(false);
            }
            release_in(&tx, id)?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// Name-only unsure blobs not judged by name at `version` yet (see [`NameTask`]).
    pub fn name_judge_queue(&self, version: &str) -> Result<Vec<NameTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, (SELECT MIN(f.path) FROM files f WHERE f.blob_sha = b.sha256 AND f.state = 'present'), \
                        b.size, b.page_count FROM blobs b \
                 WHERE {UNRESOLVED_WHERE} AND {NO_USER_VERDICT} \
                 AND b.classify_label = 'unsure' AND b.classify_by = 'name' \
                 AND (b.extract_version IS NULL OR b.extract_version != ?1) \
                 ORDER BY b.sha256"
            ))?;
            Ok(st
                .query_map([version], |r| Ok(NameTask { sha256: r.get(0)?, path: r.get(1)?, size: r.get(2)?, page_count: r.get(3)? }))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Store what the extract stage decided for a blob. For `Accepted`, call after the work is
    /// linked (the work carries the metadata; this row records how it was reached).
    pub fn set_extraction(&self, sha: &str, r: &ExtractRecord) -> Result<()> {
        let keep_doc_type = r.outcome == ExtractOutcome::Rejected || r.doc_type.is_none();
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET extract_version=?2, extract_outcome=?3, extract_reason=?4, extract_p=?5, \
                 extract_json=?6, extract_at=?7, \
                 doc_type=CASE WHEN ?8 THEN doc_type ELSE ?9 END, \
                 doc_type_conf=CASE WHEN ?8 THEN doc_type_conf ELSE NULL END, \
                 doc_type_source=CASE WHEN ?8 THEN doc_type_source ELSE 'llm' END, \
                 meta_verified=CASE WHEN ?3 = 'accepted' THEN ?10 ELSE meta_verified END \
                 WHERE sha256=?1",
                params![
                    sha,
                    r.version,
                    r.outcome.as_str(),
                    r.reason,
                    r.p_paper,
                    r.answer_json,
                    crate::icloud::now_ms(),
                    keep_doc_type,
                    r.doc_type,
                    r.verified
                ],
            )?;
            Ok(())
        })
    }

    /// Inspected blobs whose head text is empty or poor, or whose first two pages pdf-inspector
    /// flagged for OCR (for blobs inspected before the flags were stored: any blob with image
    /// pages), that were not OCR'd with `version` yet. Smallest first (cheap wins).
    pub fn ocr_queue(&self, version: &str) -> Result<Vec<OcrTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, b.page_count, b.text_quality, b.ocr_pages_json, f.path, f.where_from FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state = 'present' AND f.dataless = 0 \
                 WHERE b.inspect_state = 'done' AND {NOT_DISMISSED} \
                 AND (b.text_quality IN ('empty','poor') \
                      OR (b.ocr_pages_json IS NOT NULL AND json_valid(b.ocr_pages_json) AND EXISTS \
                          (SELECT 1 FROM json_each(b.ocr_pages_json) j WHERE j.value IN (1, 2))) \
                      OR (b.ocr_pages_json IS NULL AND b.pdf_kind IN ('Scanned','ImageBased','Mixed'))) \
                 AND (b.ocr_version IS NULL OR b.ocr_version != ?1) \
                 ORDER BY b.size, b.sha256, f.id"
            ))?;
            let rows = st.query_map([version], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            let mut out: Vec<OcrTask> = Vec::new();
            for row in rows {
                let (sha, pages, quality, ocr_pages, path, wf) = row?;
                match out.last_mut() {
                    Some(t) if t.sha256 == sha => t.files.push((path, wf)),
                    _ => out.push(OcrTask {
                        sha256: sha,
                        page_count: pages,
                        text_quality: quality,
                        ocr_pages_json: ocr_pages,
                        files: vec![(path, wf)],
                    }),
                }
            }
            Ok(out)
        })
    }

    /// Record a head OCR run. With new head text ([`OcrOutcome::Text`]) the blob's text quality
    /// and identifiers are replaced and everything decided from the old text starts over: a blob
    /// without a work goes back to metadata lookup (or `no identifier`), and its classify and
    /// extract verdicts and model-given document type are cleared; a blob with a work keeps
    /// it, and the work is re-indexed.
    pub fn set_ocr(&self, sha: &str, r: &OcrRecord) -> Result<()> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "UPDATE blobs SET ocr_version=?2, ocr_outcome=?3, ocr_detail=?4, ocr_ms=?5, ocr_at=?6 \
                 WHERE sha256=?1",
                params![sha, r.version, r.outcome.as_str(), r.detail, r.ms, crate::icloud::now_ms()],
            )?;
            if let (OcrOutcome::Text, Some(h)) = (r.outcome, &r.head) {
                tx.execute(
                    "UPDATE blobs SET text_quality=?2, identifiers_json=?3, text_state='pending' WHERE sha256=?1",
                    params![sha, h.text_quality, h.identifiers_json],
                )?;
                tx.execute(
                    "UPDATE blobs SET \
                     meta_state=CASE WHEN ?2 THEN 'pending' ELSE 'skipped' END, \
                     meta_reason=CASE WHEN ?2 THEN NULL ELSE 'no identifier' END, \
                     meta_detail=NULL, meta_verified=0, meta_attempts=0, \
                     classify_label=NULL, classify_p=NULL, classify_conf=NULL, classify_by=NULL, \
                     classify_version=NULL, classify_at=NULL, \
                     extract_version=NULL, extract_outcome=NULL, extract_reason=NULL, extract_p=NULL, \
                     extract_json=NULL, extract_at=NULL, \
                     doc_type=CASE WHEN doc_type_source='llm' THEN NULL ELSE doc_type END, \
                     doc_type_conf=CASE WHEN doc_type_source='llm' THEN NULL ELSE doc_type_conf END, \
                     doc_type_source=CASE WHEN doc_type_source='llm' THEN NULL ELSE doc_type_source END \
                     WHERE sha256=?1 AND work_id IS NULL",
                    params![sha, h.has_identifiers],
                )?;
                tx.execute(
                    "UPDATE works SET index_dirty=1 WHERE id=(SELECT work_id FROM blobs WHERE sha256=?1)",
                    [sha],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Unresolved blobs the first-page judge called a book or chapter whose kind (scholarly or
    /// not) was not judged with `version` yet: `(sha256, file name source path)`. Blobs judged
    /// with an older version are judged again even when a later stage changed their doc type
    /// (a stale "scholarly" would keep sending them to the cloud model).
    pub fn book_queue(&self, version: &str) -> Result<Vec<(String, String)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, (SELECT f.path FROM files f WHERE f.blob_sha = b.sha256 AND f.state = 'present' \
                   ORDER BY f.id LIMIT 1) FROM blobs b \
                 WHERE {UNRESOLVED_WHERE} AND {NO_USER_VERDICT} \
                 AND (b.doc_type = 'book_or_chapter' OR b.book_version IS NOT NULL) \
                 AND (b.book_version IS NULL OR b.book_version != ?1) ORDER BY b.sha256"
            ))?;
            Ok(st.query_map([version], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Store the judge's "scholarly book or not" (`label`: `scholarly` | `other`).
    pub fn set_book_kind(&self, sha: &str, label: &str, p: f64, version: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET book_label=?2, book_p=?3, book_version=?4 WHERE sha256=?1",
                params![sha, label, p, version],
            )?;
            Ok(())
        })
    }

    /// Inspected documents of at least `min_pages` pages whose front matter was not read with
    /// `version` yet (stage `front`), smallest first.
    pub fn front_queue(&self, version: &str, min_pages: i64) -> Result<Vec<FrontTask>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT b.sha256, b.page_count, b.identifiers_json, f.path, f.where_from FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state = 'present' AND f.dataless = 0 \
                 WHERE b.inspect_state = 'done' AND b.page_count >= ?2 AND {NOT_DISMISSED} \
                 AND (b.front_version IS NULL OR b.front_version != ?1) \
                 ORDER BY b.page_count, b.sha256, f.id"
            ))?;
            let rows = st.query_map(params![version, min_pages], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))
            })?;
            let mut out: Vec<FrontTask> = Vec::new();
            for row in rows {
                let (sha, pages, ids, path, wf) = row?;
                match out.last_mut() {
                    Some(t) if t.sha256 == sha => t.files.push((path, wf)),
                    _ => out.push(FrontTask { sha256: sha, page_count: pages, identifiers_json: ids, files: vec![(path, wf)] }),
                }
            }
            Ok(out)
        })
    }

    /// Record what the stage `front` read. New identifiers send a blob without a work back to
    /// the metadata queue (it was looked up, or skipped, without them).
    pub fn set_front(&self, sha: &str, r: &FrontRecord) -> Result<()> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "UPDATE blobs SET front_version=?2, front_outcome=?3, front_at=?4 WHERE sha256=?1",
                params![sha, r.version, r.outcome, crate::icloud::now_ms()],
            )?;
            if let Some(ids) = &r.identifiers_json {
                tx.execute("UPDATE blobs SET identifiers_json=?2 WHERE sha256=?1", params![sha, ids])?;
                tx.execute(
                    "UPDATE blobs SET meta_state='pending', meta_reason=NULL, meta_detail=NULL, meta_attempts=0 \
                     WHERE sha256=?1 AND work_id IS NULL AND meta_state IN ('skipped','unresolved')",
                    [sha],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Unresolved blob counts per reason (diagnostics, CLI report).
    pub fn unresolved_by_reason(&self) -> Result<Vec<(String, i64)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {REASON_EXPR} AS r, COUNT(*) FROM blobs b WHERE {UNRESOLVED_WHERE} \
                 GROUP BY r ORDER BY 2 DESC"
            ))?;
            Ok(st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn counts(&self) -> Result<LibraryCounts> {
        self.store.with_conn(|c| {
            let one = |sql: &str| -> rusqlite::Result<i64> { c.query_row(sql, [], |r| r.get(0)) };
            Ok(LibraryCounts {
                papers: one("SELECT COUNT(*) FROM works")?,
                unresolved: one(&format!(
                    "SELECT COUNT(*) FROM blobs b WHERE {UNRESOLVED_WHERE}"
                ))?,
                pdfs_seen: one("SELECT COUNT(*) FROM files WHERE state = 'present'")?,
                dataless_skipped: one(
                    "SELECT COUNT(*) FROM files WHERE state = 'present' AND dataless = 1",
                )?,
                books: one(&format!("SELECT COUNT(*) FROM works w WHERE {}", crate::works::book_sql()))?,
            })
        })
    }

    /// Whether `path` is a row in `files` (any state): the gate for open/reveal commands.
    pub fn is_known_path(&self, path: &str) -> Result<bool> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE path = ?1)",
                [path],
                |r| r.get::<_, i64>(0),
            )? != 0)
        })
    }

    /// A present, readable file path for blob `sha`, if any.
    pub fn blob_path(&self, sha: &str) -> Result<Option<String>> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT path FROM files WHERE blob_sha = ?1 AND state = 'present' \
                 AND dataless = 0 ORDER BY id LIMIT 1",
                [sha],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    /// The work this blob is filed under, if it has become one.
    pub fn work_id_of(&self, sha: &str) -> Result<Option<i64>> {
        self.store.with_conn(|c| {
            Ok(c.query_row("SELECT work_id FROM blobs WHERE sha256=?1", [sha], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten())
        })
    }

    /// Columns the verdict commands and the unresolved list's status line are built from.
    pub fn user_file_state(&self, sha: &str) -> Result<Option<UserFileState>> {
        self.store.with_conn(|c| {
            c.query_row(
                "SELECT b.work_id, \
                    (SELECT f.path FROM files f WHERE f.blob_sha = b.sha256 AND f.state = 'present' \
                     ORDER BY f.id LIMIT 1), \
                    (SELECT d.value FROM decisions d WHERE d.sha256 = b.sha256 AND d.kind = 'user_verdict'), \
                    b.extract_outcome, b.extract_reason, b.meta_state, b.text_quality \
                 FROM blobs b WHERE b.sha256 = ?1",
                [sha],
                |r| {
                    Ok(UserFileState {
                        work_id: r.get(0)?,
                        path: r.get(1)?,
                        verdict: r.get(2)?,
                        extract_outcome: r.get(3)?,
                        extract_reason: r.get(4)?,
                        meta_state: r.get(5)?,
                        text_quality: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Record the user's decision for `sha`. `false` when there is no such blob, or `value`
    /// is not `paper` | `book` | `not_paper`.
    ///
    /// `paper` / `book` send the file back through metadata (when a lookup already failed or
    /// missed) and clear the extract stage so it runs again. `not_paper` only writes the
    /// decision: the file leaves the unresolved list and is never judged again. The row lives
    /// in `decisions` (migration 1); a later scan does not overwrite it.
    pub fn set_user_verdict(&self, sha: &str, value: &str) -> Result<bool> {
        if !matches!(value, "paper" | "book" | "not_paper") {
            return Ok(false);
        }
        self.store.with_conn(|c| {
            let exists: i64 = c.query_row("SELECT COUNT(*) FROM blobs WHERE sha256=?1", [sha], |r| r.get(0))?;
            if exists == 0 {
                return Ok(false);
            }
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO decisions (sha256, kind, value, at) VALUES (?1, 'user_verdict', ?2, ?3) \
                 ON CONFLICT(sha256, kind) DO UPDATE SET value = excluded.value, at = excluded.at",
                params![sha, value, crate::icloud::now_ms()],
            )?;
            if value == "paper" || value == "book" {
                tx.execute(
                    "UPDATE blobs SET meta_state='pending', meta_reason=NULL, meta_detail=NULL, meta_attempts=0 \
                     WHERE sha256=?1 AND work_id IS NULL AND meta_state IN ('unresolved','failed')",
                    [sha],
                )?;
                tx.execute(
                    "UPDATE blobs SET extract_version=NULL, extract_outcome=NULL, extract_reason=NULL, \
                            extract_p=NULL, extract_json=NULL, extract_at=NULL \
                     WHERE sha256=?1 AND work_id IS NULL",
                    [sha],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
    }

    /// Drop the user's decision. The blob's earlier classify / extract rows are left as they are.
    pub fn clear_user_verdict(&self, sha: &str) -> Result<bool> {
        self.store.with_conn(|c| {
            Ok(c.execute("DELETE FROM decisions WHERE sha256=?1 AND kind='user_verdict'", [sha])? > 0)
        })
    }
}

/// What [`Pipeline::user_file_state`] reads off one blob.
#[derive(Debug, Clone, PartialEq)]
pub struct UserFileState {
    pub work_id: Option<i64>,
    pub path: Option<String>,
    pub verdict: Option<String>,
    pub extract_outcome: Option<String>,
    pub extract_reason: Option<String>,
    pub meta_state: String,
    /// `good` | `poor` | `empty`, or none when the file could not be read.
    pub text_quality: Option<String>,
}

/// Unlink a work's blobs, back to the start of the lookups, and delete the work.
fn release_in(tx: &rusqlite::Transaction<'_>, id: i64) -> rusqlite::Result<()> {
    // Back to the start of the lookups: the metadata stage tries the identifiers
    // again (with whatever evidence was added since, e.g. front matter).
    tx.execute(
        "UPDATE blobs SET work_id = NULL, version_label = NULL, extract_version = NULL, \
         extract_outcome = NULL, extract_reason = NULL, extract_p = NULL, extract_json = NULL, \
         extract_at = NULL, \
         meta_state = CASE WHEN meta_state IN ('unresolved','failed') THEN 'pending' ELSE meta_state END, \
         meta_reason = CASE WHEN meta_state IN ('unresolved','failed') THEN NULL ELSE meta_reason END \
         WHERE work_id = ?1",
        [id],
    )?;
    tx.execute("DELETE FROM works WHERE id = ?1", [id])?;
    Ok(())
}
