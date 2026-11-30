//! iCloud placeholders: which files are not downloaded, the cached "looks like a paper"
//! verdicts, and the lookups the copy-into-library step needs (blob, work naming data).

use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A present file recorded as an iCloud placeholder (`dataless = 1`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceholderRow {
    pub path: String,
    pub size: i64,
    pub where_from: Option<String>,
}

/// The listing verdict of one placeholder (cached per path + size), plus what is known
/// about it before any download.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredVerdict {
    /// `paper` | `not_paper` | `unsure`
    pub label: String,
    pub p_paper: f64,
    pub confidence: Option<f64>,
    /// `identifier` | `name`
    pub decided_by: Option<String>,
    /// Looks like supplementary material of a paper (counts as not a paper).
    pub supplementary: bool,
    /// Judge version that produced this (empty: judge without a version).
    pub version: String,
    /// Record found for the identifier before the download (unverified: no text to check).
    pub title: Option<String>,
    pub doi: Option<String>,
    pub year: Option<i32>,
    pub first_author: Option<String>,
    /// The pre-download lookup got a definitive answer (a record, or none).
    pub lookup_done: bool,
}

/// What the copy step needs to know about the content behind a path.
#[derive(Debug, Clone, PartialEq)]
pub struct BlobPaperInfo {
    pub sha256: String,
    pub size: i64,
    pub work_id: Option<i64>,
    pub pdf_title: Option<String>,
    pub doc_type: Option<String>,
    pub doc_type_conf: Option<f64>,
    /// `identifier` | `head` | `name` once the classify stage judged this blob.
    pub classify_by: Option<String>,
    pub where_from: Option<String>,
}

/// Fields of a work used to name its file in the library.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NamingMeta {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub first_author_family: Option<String>,
}

pub struct Icloud<'a> {
    pub(crate) store: &'a Store,
}

impl Icloud<'_> {
    /// Present placeholder files, ordered by path.
    pub fn placeholders(&self) -> Result<Vec<PlaceholderRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT path, COALESCE(size,0), where_from FROM files \
                 WHERE state='present' AND dataless=1 ORDER BY path",
            )?;
            Ok(st
                .query_map([], |r| {
                    Ok(PlaceholderRow {
                        path: r.get(0)?,
                        size: r.get(1)?,
                        where_from: r.get(2)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Cached verdicts for `(path, size)` keys; keys without a verdict are absent.
    pub fn verdicts(&self, keys: &[(String, i64)]) -> Result<HashMap<(String, i64), StoredVerdict>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT label, p_paper, confidence, decided_by, supplementary, version, title, doi, year, \
                 first_author, lookup_done FROM icloud_verdicts WHERE path=?1 AND size=?2",
            )?;
            let mut out = HashMap::new();
            for (path, size) in keys {
                let v = st
                    .query_row(params![path, size], |r| {
                        Ok(StoredVerdict {
                            label: r.get(0)?,
                            p_paper: r.get(1)?,
                            confidence: r.get(2)?,
                            decided_by: r.get(3)?,
                            supplementary: r.get::<_, i64>(4)? != 0,
                            version: r.get(5)?,
                            title: r.get(6)?,
                            doi: r.get(7)?,
                            year: r.get(8)?,
                            first_author: r.get(9)?,
                            lookup_done: r.get::<_, i64>(10)? != 0,
                        })
                    })
                    .optional()?;
                if let Some(v) = v {
                    out.insert((path.clone(), *size), v);
                }
            }
            Ok(out)
        })
    }

    pub fn set_verdict(&self, path: &str, size: i64, v: &StoredVerdict) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO icloud_verdicts (path, size, label, p_paper, at, confidence, decided_by, \
                 supplementary, version, title, doi, year, first_author, lookup_done) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14) \
                 ON CONFLICT(path, size) DO UPDATE SET label=?3, p_paper=?4, at=?5, confidence=?6, \
                 decided_by=?7, supplementary=?8, version=?9, title=?10, doi=?11, year=?12, \
                 first_author=?13, lookup_done=?14",
                params![
                    path,
                    size,
                    v.label,
                    v.p_paper,
                    now_ms(),
                    v.confidence,
                    v.decided_by,
                    v.supplementary,
                    v.version,
                    v.title,
                    v.doi,
                    v.year,
                    v.first_author,
                    v.lookup_done
                ],
            )?;
            Ok(())
        })
    }

    /// The blob behind a present file path, if the file has been hashed.
    pub fn blob_for_path(&self, path: &str) -> Result<Option<BlobPaperInfo>> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT b.sha256, b.size, b.work_id, b.pdf_title, b.doc_type, b.doc_type_conf, b.classify_by, f.where_from \
                 FROM files f JOIN blobs b ON b.sha256 = f.blob_sha \
                 WHERE f.path = ?1 AND f.state = 'present'",
                [path],
                |r| {
                    Ok(BlobPaperInfo {
                        sha256: r.get(0)?,
                        size: r.get(1)?,
                        work_id: r.get(2)?,
                        pdf_title: r.get(3)?,
                        doc_type: r.get(4)?,
                        doc_type_conf: r.get(5)?,
                        classify_by: r.get(6)?,
                        where_from: r.get(7)?,
                    })
                },
            )
            .optional()?)
        })
    }

    pub fn naming_meta(&self, work_id: i64) -> Result<Option<NamingMeta>> {
        self.store.with_conn(|c| {
            let base: Option<(Option<String>, Option<i32>)> = c
                .query_row("SELECT title, year FROM works WHERE id=?1", [work_id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            let Some((title, year)) = base else { return Ok(None) };
            let family: Option<String> = c
                .query_row(
                    "SELECT COALESCE(a.family, a.display_name) FROM work_authors wa \
                     JOIN authors a ON a.id = wa.author_id WHERE wa.work_id=?1 \
                     ORDER BY wa.position LIMIT 1",
                    [work_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            Ok(Some(NamingMeta {
                title,
                year,
                first_author_family: family,
            }))
        })
    }

    /// Whether a managed (library) file already holds blob `sha`.
    pub fn has_managed_copy(&self, sha: &str) -> Result<bool> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE blob_sha=?1 AND role='managed' AND state='present')",
                [sha],
                |r| r.get::<_, i64>(0),
            )? != 0)
        })
    }

    /// Record a content-based document-type answer (source `llm`: the local chooser model).
    pub fn set_doc_type(&self, sha: &str, label: &str, confidence: f64) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "UPDATE blobs SET doc_type=?2, doc_type_conf=?3, doc_type_source='llm' WHERE sha256=?1",
                params![sha, label, confidence],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileRole, FoundFileRow};

    fn found(path: &str, size: i64, dataless: bool) -> FoundFileRow {
        FoundFileRow {
            path: path.into(),
            size,
            mtime_ms: 1,
            dev: 1,
            inode: size,
            dataless,
            where_from: None,
            role: FileRole::Linked,
        }
    }

    #[test]
    fn placeholders_and_verdict_cache() {
        let s = Store::open_in_memory().unwrap();
        s.files().upsert_found(&found("/i/b.pdf", 20, true)).unwrap();
        s.files().upsert_found(&found("/i/a.pdf", 10, true)).unwrap();
        s.files().upsert_found(&found("/l/c.pdf", 30, false)).unwrap();
        let p = s.icloud().placeholders().unwrap();
        assert_eq!(p.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["/i/a.pdf", "/i/b.pdf"]);

        let ic = s.icloud();
        let v = |label: &str, p: f64| StoredVerdict { label: label.into(), p_paper: p, ..Default::default() };
        ic.set_verdict("/i/a.pdf", 10, &v("paper", 0.9)).unwrap();
        ic.set_verdict(
            "/i/a.pdf",
            10,
            &StoredVerdict {
                decided_by: Some("identifier".into()),
                title: Some("A title".into()),
                year: Some(2024),
                version: "v1".into(),
                lookup_done: true,
                ..v("unsure", 0.5)
            },
        )
        .unwrap();
        let keys = vec![("/i/a.pdf".to_string(), 10), ("/i/a.pdf".to_string(), 11)];
        let v = ic.verdicts(&keys).unwrap();
        assert_eq!(v.len(), 1, "a different size is a different key");
        assert_eq!(v[&keys[0]].label, "unsure");
        assert_eq!(v[&keys[0]].title.as_deref(), Some("A title"));
        assert!(v[&keys[0]].lookup_done && v[&keys[0]].version == "v1");
    }

    #[test]
    fn naming_meta_uses_first_author() {
        use crate::{Author, WorkMeta};
        let s = Store::open_in_memory().unwrap();
        let meta = WorkMeta {
            title: Some("T".into()),
            year: Some(2020),
            authors: vec![
                Author { family: Some("Smith".into()), given: Some("A".into()), orcid: None },
                Author { family: Some("Zed".into()), given: None, orcid: None },
            ],
            ..Default::default()
        };
        let id = s.works().upsert_resolved(&meta, &[]).unwrap();
        let n = s.icloud().naming_meta(id).unwrap().unwrap();
        assert_eq!(n.first_author_family.as_deref(), Some("Smith"));
        assert_eq!(n.year, Some(2020));
        assert!(s.icloud().naming_meta(999).unwrap().is_none());
    }
}
