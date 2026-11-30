//! Works, authors and per-field provenance (DESIGN 5.2, 6.5, 6.6).
//!
//! The plain data types here (`WorkMeta`, `Author`, `FieldSource`) are what the
//! metadata resolver produces and what `upsert_resolved` persists; `paperca-meta`
//! re-exports them.

use crate::{Result, Store};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub family: Option<String>,
    pub given: Option<String>,
    pub orcid: Option<String>,
}

impl Author {
    pub fn display_name(&self) -> String {
        match (&self.given, &self.family) {
            (Some(g), Some(f)) => format!("{g} {f}"),
            (None, Some(f)) => f.clone(),
            (Some(g), None) => g.clone(),
            (None, None) => String::new(),
        }
    }
}

/// Resolved bibliographic record. Serde names equal the `field_provenance.field` names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkMeta {
    pub title: Option<String>,
    pub authors: Vec<Author>,
    pub year: Option<i32>,
    /// ISO date, possibly partial (`2007`, `2007-12`, `2007-12-06`).
    pub date: Option<String>,
    pub venue: Option<String>,
    pub volume: Option<String>,
    pub issue: Option<String>,
    pub pages: Option<String>,
    pub doi: Option<String>,
    pub arxiv_id: Option<String>,
    pub pmid: Option<String>,
    pub pmcid: Option<String>,
    pub openalex_id: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    pub language: Option<String>,
    #[serde(rename = "type")]
    pub work_type: Option<String>,
    pub oa_url: Option<String>,
    pub cited_by_count: Option<i64>,
    pub referenced_openalex_ids: Vec<String>,
    /// Keywords printed in the paper (the extract stage). Empty = unknown, never erases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// ISBN-13s of a book (print, electronic). Empty = unknown, never erases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub isbns: Vec<String>,
    /// Publisher of a book.
    #[serde(default)]
    pub publisher: Option<String>,
    /// Book series (Crossref's container title of a book).
    #[serde(default)]
    pub series: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldSource {
    pub field: String,
    pub source: String,
    pub confidence: f64,
}

/// `works` columns written from `WorkMeta` (serde field name, column).
const COLUMNS: &[(&str, &str)] = &[
    ("title", "title"),
    ("abstract", "abstract"),
    ("year", "year"),
    ("date", "date"),
    ("venue", "venue"),
    ("volume", "volume"),
    ("issue", "issue"),
    ("pages", "pages"),
    ("language", "language"),
    ("type", "type"),
    ("doi", "doi"),
    ("arxiv_id", "arxiv_id"),
    ("pmid", "pmid"),
    ("pmcid", "pmcid"),
    ("openalex_id", "openalex_id"),
    ("oa_url", "oa_url"),
    ("cited_by_count", "cited_by_count"),
    ("keywords", "keywords_json"),
    ("isbns", "isbns_json"),
    ("publisher", "publisher"),
    ("series", "series"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// Most recently added first.
    #[default]
    AddedDesc,
    /// Newest publication year first, unknown years last.
    YearDesc,
    /// Case-insensitive title, A to Z.
    TitleAsc,
}

#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    pub offset: i64,
    /// `0` is treated as 50.
    pub limit: i64,
    pub sort: SortKey,
    pub year_from: Option<i32>,
    pub year_to: Option<i32>,
    /// Only books and their chapters.
    pub books_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkSummary {
    pub id: i64,
    pub title: Option<String>,
    pub first_author: Option<String>,
    pub author_count: i64,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    pub has_abstract: bool,
    /// Unix ms the work row was created.
    pub added_at: i64,
    /// Present files linked to this work (through any of its blobs).
    pub file_count: i64,
    /// `works.type`: Crossref's vocabulary (`journal-article`, `book`, `book-chapter`, …) or
    /// the extract stage's (`thesis`, `preprint`, …).
    pub work_type: Option<String>,
    /// Publisher (books).
    pub publisher: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkAuthor {
    pub position: i64,
    pub display_name: String,
    pub family: Option<String>,
    pub given: Option<String>,
    pub orcid: Option<String>,
    pub affiliation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProvenanceRow {
    pub field: String,
    pub value_json: String,
    pub source: String,
    pub confidence: Option<f64>,
    pub locked: bool,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkFile {
    pub path: String,
    pub role: String,
    pub state: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkBlob {
    pub sha256: String,
    pub version_label: Option<String>,
    pub is_primary: bool,
    pub files: Vec<WorkFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkDetail {
    pub id: i64,
    pub meta: WorkMeta,
    pub primary_blob_sha: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub authors: Vec<WorkAuthor>,
    pub provenance: Vec<ProvenanceRow>,
    pub blobs: Vec<WorkBlob>,
    /// DOI of the journal version when this work's PDF is a preprint.
    pub published_version_doi: Option<String>,
    /// Some linked blob's record title was found on the PDF's first pages.
    pub verified: bool,
}

/// Columns for [`WorkSummary`], selected from `works w`.
const SUMMARY_COLS: &str = "w.id, w.title, \
    (SELECT a.display_name FROM work_authors wa JOIN authors a ON a.id = wa.author_id \
       WHERE wa.work_id = w.id ORDER BY wa.position LIMIT 1), \
    (SELECT COUNT(*) FROM work_authors wa WHERE wa.work_id = w.id), \
    w.year, w.venue, w.doi, (w.abstract IS NOT NULL AND w.abstract != ''), w.created_at, \
    (SELECT COUNT(*) FROM files f JOIN blobs b ON b.sha256 = f.blob_sha \
       WHERE b.work_id = w.id AND f.state = 'present'), \
    w.type, w.publisher";

fn summary_from_row(r: &rusqlite::Row) -> rusqlite::Result<WorkSummary> {
    Ok(WorkSummary {
        id: r.get(0)?,
        title: r.get(1)?,
        first_author: r.get(2)?,
        author_count: r.get(3)?,
        year: r.get(4)?,
        venue: r.get(5)?,
        doi: r.get(6)?,
        has_abstract: r.get::<_, i64>(7)? != 0,
        added_at: r.get(8)?,
        file_count: r.get(9)?,
        work_type: r.get(10)?,
        publisher: r.get(11)?,
    })
}

pub struct Works<'a> {
    pub(crate) store: &'a Store,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn to_sql(v: &Value) -> SqlValue {
    match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => SqlValue::Integer(i),
            None => SqlValue::Real(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => SqlValue::Text(s.clone()),
        other => SqlValue::Text(other.to_string()),
    }
}

/// `works.type` values of a whole book (Crossref's book types, and `book` from the extract
/// stage). A chapter shares its book's ISBN, so ISBNs only identify works of these types.
pub const WHOLE_BOOK_TYPES: &[&str] = &["book", "monograph", "edited-book", "reference-book"];
/// `works.type` values of a part of a book (Crossref's, and `book-chapter` from extraction).
pub const BOOK_PART_TYPES: &[&str] = &["book-chapter", "book-section", "book-part", "book-track", "reference-entry"];

/// SQL condition: work `w` is a book or a part of one.
pub(crate) fn book_sql() -> String {
    let all: Vec<String> = WHOLE_BOOK_TYPES.iter().chain(BOOK_PART_TYPES).map(|t| format!("'{t}'")).collect();
    format!("w.type IN ({})", all.join(","))
}

pub fn is_whole_book(work_type: Option<&str>) -> bool {
    work_type.is_some_and(|t| WHOLE_BOOK_TYPES.contains(&t))
}

fn find_work(c: &Connection, meta: &WorkMeta) -> Result<Option<i64>> {
    let probes: [(&str, Option<&String>); 3] = [
        ("doi", meta.doi.as_ref()),
        ("arxiv_id", meta.arxiv_id.as_ref()),
        ("pmid", meta.pmid.as_ref()),
    ];
    for (col, val) in probes {
        if let Some(v) = val {
            let sql = format!("SELECT id FROM works WHERE {col} = ?1 ORDER BY id LIMIT 1");
            if let Some(id) = c.query_row(&sql, [v], |r| r.get(0)).optional()? {
                return Ok(Some(id));
            }
        }
    }
    if is_whole_book(meta.work_type.as_deref()) {
        let types = WHOLE_BOOK_TYPES.iter().map(|t| format!("'{t}'")).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT w.id FROM works w, json_each(w.isbns_json) j \
             WHERE w.type IN ({types}) AND j.value = ?1 ORDER BY w.id LIMIT 1"
        );
        for isbn in &meta.isbns {
            if let Some(id) = c.query_row(&sql, [isbn], |r| r.get(0)).optional()? {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
}

fn write_authors(c: &Connection, work_id: i64, authors: &[Author]) -> Result<()> {
    c.execute("DELETE FROM work_authors WHERE work_id = ?1", [work_id])?;
    for (pos, a) in authors.iter().enumerate() {
        let name = a.display_name();
        let existing: Option<i64> = match &a.orcid {
            Some(o) => c
                .query_row(
                    "SELECT id FROM authors WHERE orcid = ?1 LIMIT 1",
                    [o],
                    |r| r.get(0),
                )
                .optional()?,
            None => c
                .query_row(
                    "SELECT id FROM authors WHERE orcid IS NULL AND display_name = ?1 \
                     AND family IS ?2 AND given IS ?3 LIMIT 1",
                    params![name, a.family, a.given],
                    |r| r.get(0),
                )
                .optional()?,
        };
        let author_id = match existing {
            Some(id) => id,
            None => {
                c.execute(
                    "INSERT INTO authors (display_name, family, given, orcid) VALUES (?1,?2,?3,?4)",
                    params![name, a.family, a.given, a.orcid],
                )?;
                c.last_insert_rowid()
            }
        };
        c.execute(
            "INSERT INTO work_authors (work_id, author_id, position) VALUES (?1,?2,?3)",
            params![work_id, author_id, pos as i64],
        )?;
    }
    Ok(())
}

impl Works<'_> {
    /// Insert a new work or merge into the existing one matched by DOI, arXiv id or PMID.
    ///
    /// Fields that carry a `locked` provenance row are never touched. `None` values never
    /// erase existing data. Identifier columns already owned by another work are skipped
    /// (the caller decides about merging works).
    pub fn upsert_resolved(&self, meta: &WorkMeta, provenance: &[FieldSource]) -> Result<i64> {
        let mut meta = meta.clone();
        meta.doi = meta.doi.take().map(|d| d.trim().to_lowercase());
        let json = serde_json::to_value(&meta)?;
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let existing = find_work(&tx, &meta)?;
            let work_id = match existing {
                Some(id) => id,
                None => {
                    tx.execute(
                        "INSERT INTO works (created_at, updated_at) VALUES (?1, ?1)",
                        [now],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            let locked: Vec<String> = {
                let mut st = tx.prepare(
                    "SELECT DISTINCT field FROM field_provenance WHERE work_id = ?1 AND locked = 1",
                )?;
                st.query_map([work_id], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?
            };
            let is_locked = |f: &str| locked.iter().any(|l| l == f);

            for (field, col) in COLUMNS {
                let v = &json[*field];
                if v.is_null() || is_locked(field) {
                    continue;
                }
                if matches!(*field, "doi" | "arxiv_id" | "pmid") {
                    let taken: Option<i64> = tx
                        .query_row(
                            &format!("SELECT id FROM works WHERE {col} = ?1 AND id != ?2 LIMIT 1"),
                            params![to_sql(v), work_id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if taken.is_some() {
                        continue;
                    }
                }
                tx.execute(
                    &format!("UPDATE works SET {col} = ?1 WHERE id = ?2"),
                    params![to_sql(v), work_id],
                )?;
            }
            tx.execute(
                "UPDATE works SET updated_at = ?1, index_dirty = 1 WHERE id = ?2",
                params![now, work_id],
            )?;

            if !meta.authors.is_empty() && !is_locked("authors") {
                write_authors(&tx, work_id, &meta.authors)?;
            }

            for p in provenance {
                let v = &json[p.field.as_str()];
                if v.is_null() || is_locked(&p.field) {
                    continue;
                }
                tx.execute(
                    "INSERT INTO field_provenance (work_id, field, value_json, source, confidence, locked, at) \
                     VALUES (?1,?2,?3,?4,?5,0,?6) \
                     ON CONFLICT(work_id, field, source) DO UPDATE SET \
                       value_json = excluded.value_json, confidence = excluded.confidence, at = excluded.at \
                     WHERE field_provenance.locked = 0",
                    params![work_id, p.field, v.to_string(), p.source, p.confidence, now],
                )?;
            }
            tx.commit()?;
            Ok(work_id)
        })
    }

    /// A work whose title was read off a PDF by the model (`field_provenance` source `llm`) and
    /// equals `title` once case and whitespace are ignored. Used to put a second copy of the same
    /// document (e.g. the anonymised review copy of a thesis) under one work.
    pub fn find_model_work_by_title(&self, title: &str) -> Result<Option<i64>> {
        let key = |t: &str| t.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect::<String>();
        let want = key(title);
        if want.is_empty() {
            return Ok(None);
        }
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT w.id, w.title FROM works w JOIN field_provenance p \
                 ON p.work_id = w.id AND p.field = 'title' AND p.source = 'llm' \
                 WHERE w.title IS NOT NULL ORDER BY w.id",
            )?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, t) = row?;
                if key(&t) == want {
                    return Ok(Some(id));
                }
            }
            Ok(None)
        })
    }

    /// Fill only the fields `work_id` does not have yet (columns that are NULL, authors when it
    /// has none), recording provenance for what was filled. Locked fields are never touched.
    pub fn fill_missing(&self, work_id: i64, meta: &WorkMeta, provenance: &[FieldSource]) -> Result<()> {
        let json = serde_json::to_value(meta)?;
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let mut filled: Vec<&str> = Vec::new();
            for (field, col) in COLUMNS {
                let v = &json[*field];
                if v.is_null() || matches!(*field, "doi" | "arxiv_id" | "pmid") {
                    continue;
                }
                let n = tx.execute(
                    &format!(
                        "UPDATE works SET {col} = ?1 WHERE id = ?2 AND {col} IS NULL AND NOT EXISTS \
                         (SELECT 1 FROM field_provenance WHERE work_id = ?2 AND field = ?3 AND locked = 1)"
                    ),
                    params![to_sql(v), work_id, field],
                )?;
                if n > 0 {
                    filled.push(field);
                }
            }
            let has_authors: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM work_authors WHERE work_id = ?1)", [work_id], |r| r.get(0))?;
            if !has_authors && !meta.authors.is_empty() {
                write_authors(&tx, work_id, &meta.authors)?;
                filled.push("authors");
            }
            for p in provenance.iter().filter(|p| filled.contains(&p.field.as_str())) {
                tx.execute(
                    "INSERT INTO field_provenance (work_id, field, value_json, source, confidence, locked, at) \
                     VALUES (?1,?2,?3,?4,?5,0,?6) \
                     ON CONFLICT(work_id, field, source) DO UPDATE SET \
                       value_json = excluded.value_json, confidence = excluded.confidence, at = excluded.at \
                     WHERE field_provenance.locked = 0",
                    params![work_id, p.field, json[p.field.as_str()].to_string(), p.source, p.confidence, now],
                )?;
            }
            tx.execute("UPDATE works SET updated_at = ?1, index_dirty = 1 WHERE id = ?2", params![now, work_id])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Attach a blob to a work; the work's primary blob defaults to the first one linked.
    pub fn link_blob(&self, sha: &str, work_id: i64, version_label: Option<&str>) -> Result<()> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let n = tx.execute(
                "UPDATE blobs SET work_id = ?1, version_label = ?2 WHERE sha256 = ?3",
                params![work_id, version_label, sha],
            )?;
            if n == 0 {
                return Err(rusqlite::Error::QueryReturnedNoRows.into());
            }
            tx.execute(
                "UPDATE works SET primary_blob_sha = ?2 WHERE id = ?1 AND primary_blob_sha IS NULL",
                params![work_id, sha],
            )?;
            tx.execute("UPDATE works SET index_dirty = 1 WHERE id = ?1", [work_id])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// The work that owns `doi` (normalised to lower case), if any.
    pub fn find_by_doi(&self, doi: &str) -> Result<Option<i64>> {
        let doi = doi.trim().to_lowercase();
        self.store.with_conn(|c| {
            Ok(c.query_row("SELECT id FROM works WHERE doi = ?1 ORDER BY id LIMIT 1", [doi], |r| r.get(0))
                .optional()?)
        })
    }

    pub fn count(&self) -> Result<i64> {
        self.store
            .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM works", [], |r| r.get(0))?))
    }

    /// Every blob hash the library still has a record of: a `blobs` row, a `files` row pointing
    /// at one, or a work naming it as its primary file. A file being offline (iCloud, an
    /// unplugged drive) does not remove its records, so it stays in this set.
    pub fn known_blob_shas(&self) -> Result<std::collections::HashSet<String>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT sha256 FROM blobs \
                 UNION SELECT blob_sha FROM files WHERE blob_sha IS NOT NULL \
                 UNION SELECT primary_blob_sha FROM works WHERE primary_blob_sha IS NOT NULL",
            )?;
            Ok(st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// `(blob sha, work id, is the work's primary blob)` for every blob that belongs to a work.
    pub fn blob_work_links(&self) -> Result<Vec<(String, i64, bool)>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT b.sha256, b.work_id, COALESCE(w.primary_blob_sha = b.sha256, 0) \
                 FROM blobs b JOIN works w ON w.id = b.work_id",
            )?;
            Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Every work id, ascending.
    pub fn ids(&self) -> Result<Vec<i64>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare("SELECT id FROM works ORDER BY id")?;
            Ok(st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn get(&self, work_id: i64) -> Result<Option<WorkDetail>> {
        self.store.with_conn(|c| {
            let base = c
                .query_row(
                    "SELECT title, abstract, year, date, venue, volume, issue, pages, language, type, \
                     doi, arxiv_id, pmid, pmcid, openalex_id, oa_url, cited_by_count, primary_blob_sha, \
                     created_at, updated_at, published_version_doi, \
                     EXISTS (SELECT 1 FROM blobs b WHERE b.work_id = works.id AND b.meta_verified = 1), \
                     keywords_json, isbns_json, publisher, series \
                     FROM works WHERE id = ?1",
                    [work_id],
                    |r| {
                        let meta = WorkMeta {
                            title: r.get(0)?,
                            abstract_text: r.get(1)?,
                            year: r.get(2)?,
                            date: r.get(3)?,
                            venue: r.get(4)?,
                            volume: r.get(5)?,
                            issue: r.get(6)?,
                            pages: r.get(7)?,
                            language: r.get(8)?,
                            work_type: r.get(9)?,
                            doi: r.get(10)?,
                            arxiv_id: r.get(11)?,
                            pmid: r.get(12)?,
                            pmcid: r.get(13)?,
                            openalex_id: r.get(14)?,
                            oa_url: r.get(15)?,
                            cited_by_count: r.get(16)?,
                            keywords: r
                                .get::<_, Option<String>>(22)?
                                .and_then(|j| serde_json::from_str(&j).ok())
                                .unwrap_or_default(),
                            isbns: r
                                .get::<_, Option<String>>(23)?
                                .and_then(|j| serde_json::from_str(&j).ok())
                                .unwrap_or_default(),
                            publisher: r.get(24)?,
                            series: r.get(25)?,
                            ..Default::default()
                        };
                        Ok((
                            meta,
                            r.get::<_, Option<String>>(17)?,
                            r.get::<_, i64>(18)?,
                            r.get::<_, i64>(19)?,
                            r.get::<_, Option<String>>(20)?,
                            r.get::<_, i64>(21)? != 0,
                        ))
                    },
                )
                .optional()?;
            let Some((mut meta, primary, created_at, updated_at, published_version_doi, verified)) = base
            else {
                return Ok(None);
            };

            let authors: Vec<WorkAuthor> = {
                let mut st = c.prepare(
                    "SELECT wa.position, a.display_name, a.family, a.given, a.orcid, wa.affiliation \
                     FROM work_authors wa JOIN authors a ON a.id = wa.author_id \
                     WHERE wa.work_id = ?1 ORDER BY wa.position",
                )?;
                st.query_map([work_id], |r| {
                    Ok(WorkAuthor {
                        position: r.get(0)?,
                        display_name: r.get(1)?,
                        family: r.get(2)?,
                        given: r.get(3)?,
                        orcid: r.get(4)?,
                        affiliation: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?
            };
            meta.authors = authors
                .iter()
                .map(|a| Author {
                    family: a.family.clone(),
                    given: a.given.clone(),
                    orcid: a.orcid.clone(),
                })
                .collect();

            let provenance: Vec<ProvenanceRow> = {
                let mut st = c.prepare(
                    "SELECT field, value_json, source, confidence, locked, at FROM field_provenance \
                     WHERE work_id = ?1 ORDER BY field, source",
                )?;
                st.query_map([work_id], |r| {
                    Ok(ProvenanceRow {
                        field: r.get(0)?,
                        value_json: r.get(1)?,
                        source: r.get(2)?,
                        confidence: r.get(3)?,
                        locked: r.get::<_, i64>(4)? != 0,
                        at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?
            };
            if let Some(row) = provenance
                .iter()
                .find(|p| p.field == "referenced_openalex_ids")
                && let Ok(ids) = serde_json::from_str::<Vec<String>>(&row.value_json)
            {
                meta.referenced_openalex_ids = ids;
            }

            let mut blobs: Vec<WorkBlob> = {
                let mut st = c.prepare(
                    "SELECT sha256, version_label FROM blobs WHERE work_id = ?1 ORDER BY rowid",
                )?;
                st.query_map([work_id], |r| {
                    let sha: String = r.get(0)?;
                    Ok(WorkBlob {
                        is_primary: primary.as_deref() == Some(sha.as_str()),
                        sha256: sha,
                        version_label: r.get(1)?,
                        files: Vec::new(),
                    })
                })?
                .collect::<std::result::Result<_, _>>()?
            };
            for b in &mut blobs {
                let mut st = c.prepare(
                    "SELECT path, role, state, COALESCE(size,0) FROM files WHERE blob_sha = ?1 ORDER BY id",
                )?;
                b.files = st
                    .query_map([&b.sha256], |r| {
                        Ok(WorkFile {
                            path: r.get(0)?,
                            role: r.get(1)?,
                            state: r.get(2)?,
                            size: r.get(3)?,
                        })
                    })?
                    .collect::<std::result::Result<_, _>>()?;
            }

            Ok(Some(WorkDetail {
                id: work_id,
                meta,
                primary_blob_sha: primary,
                created_at,
                updated_at,
                authors,
                provenance,
                blobs,
                published_version_doi,
                verified,
            }))
        })
    }

    /// Summaries for `ids`, in the order given (unknown ids are skipped).
    pub fn summaries(&self, ids: &[i64]) -> Result<Vec<WorkSummary>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {SUMMARY_COLS} FROM works w WHERE w.id = ?1"))?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(s) = st.query_row([id], summary_from_row).optional()? {
                    out.push(s);
                }
            }
            Ok(out)
        })
    }

    pub fn set_published_version_doi(&self, work_id: i64, doi: &str) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE works SET published_version_doi = ?2 WHERE id = ?1",
                params![work_id, doi.trim().to_lowercase()],
            )?;
            Ok(())
        })
    }

    pub fn list(&self, q: &ListQuery) -> Result<Page<WorkSummary>> {
        let limit = if q.limit <= 0 { 50 } else { q.limit };
        let offset = q.offset.max(0);
        let order = match q.sort {
            SortKey::AddedDesc => "w.created_at DESC, w.id DESC",
            SortKey::YearDesc => "w.year IS NULL, w.year DESC, w.id DESC",
            SortKey::TitleAsc => "w.title IS NULL, w.title COLLATE NOCASE ASC, w.id ASC",
        };
        let filter = format!(
            "(?1 IS NULL OR w.year >= ?1) AND (?2 IS NULL OR w.year <= ?2){}",
            if q.books_only { format!(" AND {}", book_sql()) } else { String::new() }
        );
        self.store.with_conn(|c| {
            let total: i64 = c.query_row(
                &format!("SELECT COUNT(*) FROM works w WHERE {filter}"),
                params![q.year_from, q.year_to],
                |r| r.get(0),
            )?;
            let sql = format!(
                "SELECT {SUMMARY_COLS} FROM works w WHERE {filter} ORDER BY {order} LIMIT ?3 OFFSET ?4"
            );
            let mut st = c.prepare(&sql)?;
            let items = st
                .query_map(params![q.year_from, q.year_to, limit, offset], summary_from_row)?
                .collect::<std::result::Result<_, _>>()?;
            Ok(Page {
                items,
                total,
                offset,
                limit,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(title: &str, doi: &str, year: i32) -> WorkMeta {
        WorkMeta {
            title: Some(title.into()),
            doi: Some(doi.into()),
            year: Some(year),
            authors: vec![
                Author {
                    family: Some("Doe".into()),
                    given: Some("Jane".into()),
                    orcid: None,
                },
                Author {
                    family: Some("Roe".into()),
                    given: Some("Rich".into()),
                    orcid: Some("0000-0001".into()),
                },
            ],
            ..Default::default()
        }
    }

    fn prov(field: &str) -> FieldSource {
        FieldSource {
            field: field.into(),
            source: "crossref".into(),
            confidence: 0.9,
        }
    }

    #[test]
    fn upsert_creates_then_merges_by_doi() {
        let s = Store::open_in_memory().unwrap();
        let w = s.works();
        let id = w
            .upsert_resolved(
                &meta("A Title", "10.1/ABC", 2020),
                &[prov("title"), prov("authors")],
            )
            .unwrap();
        let m2 = WorkMeta {
            doi: Some("10.1/abc".into()),
            pmid: Some("42".into()),
            abstract_text: Some("abs".into()),
            venue: Some("Nature".into()),
            ..Default::default()
        };
        let id2 = w.upsert_resolved(&m2, &[prov("abstract")]).unwrap();
        assert_eq!(id, id2);
        assert_eq!(w.count().unwrap(), 1);
        let d = w.get(id).unwrap().unwrap();
        assert_eq!(d.meta.title.as_deref(), Some("A Title"));
        assert_eq!(d.meta.doi.as_deref(), Some("10.1/abc"));
        assert_eq!(d.meta.pmid.as_deref(), Some("42"));
        assert_eq!(d.meta.venue.as_deref(), Some("Nature"));
        assert_eq!(d.authors.len(), 2);
        assert_eq!(d.authors[1].orcid.as_deref(), Some("0000-0001"));
        assert!(
            d.provenance
                .iter()
                .any(|p| p.field == "title" && p.value_json == "\"A Title\"")
        );
        // Matches by pmid too.
        let id3 = w
            .upsert_resolved(
                &WorkMeta {
                    pmid: Some("42".into()),
                    year: Some(2021),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        assert_eq!(id, id3);
    }

    #[test]
    fn locked_fields_survive() {
        let s = Store::open_in_memory().unwrap();
        let w = s.works();
        let id = w
            .upsert_resolved(&meta("Mine", "10.1/x", 2020), &[prov("title")])
            .unwrap();
        s.with_conn(|c| {
            c.execute(
                "UPDATE field_provenance SET locked = 1 WHERE work_id = ?1 AND field = 'title'",
                [id],
            )?;
            c.execute(
                "INSERT INTO field_provenance (work_id, field, value_json, source, locked, at) \
                 VALUES (?1,'authors','[]','user',1,0)",
                [id],
            )?;
            Ok(())
        })
        .unwrap();
        let mut m = meta("Theirs", "10.1/x", 2022);
        m.authors = vec![Author {
            family: Some("New".into()),
            given: None,
            orcid: None,
        }];
        w.upsert_resolved(&m, &[prov("title"), prov("year")])
            .unwrap();
        let d = w.get(id).unwrap().unwrap();
        assert_eq!(d.meta.title.as_deref(), Some("Mine"));
        assert_eq!(d.meta.year, Some(2022));
        assert_eq!(d.authors.len(), 2);
        let t = d.provenance.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(t.value_json, "\"Mine\"");
        assert!(t.locked);
    }

    #[test]
    fn identifier_owned_by_other_work_is_not_stolen() {
        let s = Store::open_in_memory().unwrap();
        let w = s.works();
        let a = w.upsert_resolved(&meta("A", "10.1/a", 2020), &[]).unwrap();
        let b = w
            .upsert_resolved(
                &WorkMeta {
                    title: Some("B".into()),
                    arxiv_id: Some("1".into()),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        assert_ne!(a, b);
        // doi matches `a` first; arxiv_id "1" belongs to `b`, so it must not move.
        let a2 = w
            .upsert_resolved(
                &WorkMeta {
                    arxiv_id: Some("1".into()),
                    doi: Some("10.1/a".into()),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        assert_eq!(a2, a);
        assert_eq!(w.get(a).unwrap().unwrap().meta.arxiv_id, None);
        assert_eq!(
            w.get(b).unwrap().unwrap().meta.arxiv_id.as_deref(),
            Some("1")
        );
    }

    #[test]
    fn link_blob_get_files_and_list() {
        let s = Store::open_in_memory().unwrap();
        let w = s.works();
        let a = w
            .upsert_resolved(&meta("Zeta", "10.1/z", 2019), &[])
            .unwrap();
        let b = w
            .upsert_resolved(
                &WorkMeta {
                    title: Some("alpha".into()),
                    abstract_text: Some("x".into()),
                    year: Some(2023),
                    doi: Some("10.1/al".into()),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        let c = w
            .upsert_resolved(
                &WorkMeta {
                    title: Some("NoYear".into()),
                    doi: Some("10.1/ny".into()),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        s.with_conn(|cn| {
            cn.execute(
                "INSERT INTO blobs (sha256, size) VALUES ('aa', 1), ('bb', 2)",
                [],
            )?;
            cn.execute(
                "INSERT INTO files (path, blob_sha, role, first_seen, last_seen) \
                 VALUES ('/lib/z.pdf','aa','managed',0,0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        w.link_blob("aa", a, Some("published")).unwrap();
        w.link_blob("bb", a, Some("preprint_v1")).unwrap();
        assert!(w.link_blob("zz", a, None).is_err());
        let d = w.get(a).unwrap().unwrap();
        assert_eq!(d.primary_blob_sha.as_deref(), Some("aa"));
        assert_eq!(d.blobs.len(), 2);
        assert!(d.blobs[0].is_primary);
        assert_eq!(d.blobs[0].files[0].path, "/lib/z.pdf");
        assert!(w.get(999).unwrap().is_none());

        let q = |sort, from, to| ListQuery {
            limit: 10,
            sort,
            year_from: from,
            year_to: to,
            ..Default::default()
        };
        let ids = |p: &Page<WorkSummary>| p.items.iter().map(|i| i.id).collect::<Vec<_>>();
        let p = w.list(&q(SortKey::TitleAsc, None, None)).unwrap();
        assert_eq!(p.total, 3);
        assert_eq!(ids(&p), vec![b, c, a]);
        let p = w.list(&q(SortKey::YearDesc, None, None)).unwrap();
        assert_eq!(ids(&p), vec![b, a, c]);
        let p = w.list(&q(SortKey::AddedDesc, None, None)).unwrap();
        assert_eq!(p.items[0].id, c);
        let p = w
            .list(&q(SortKey::YearDesc, Some(2020), Some(2025)))
            .unwrap();
        assert_eq!((p.total, p.items.len()), (1, 1));
        let all = w.list(&q(SortKey::YearDesc, None, None)).unwrap();
        let za = all.items.iter().find(|i| i.id == a).unwrap();
        assert_eq!(
            (za.first_author.as_deref(), za.author_count, za.has_abstract),
            (Some("Jane Doe"), 2, false)
        );
        assert!(all.items.iter().find(|i| i.id == b).unwrap().has_abstract);
        let page2 = w
            .list(&ListQuery {
                offset: 2,
                limit: 2,
                sort: SortKey::TitleAsc,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page2.items.len(), 1);
    }
}
