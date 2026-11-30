//! `files` and `blobs` repositories: the scan/hash side of DESIGN §5.1.

use crate::{Result, Store};
use rusqlite::{OptionalExtension, Row, params};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileRole {
    Managed,
    #[default]
    Linked,
    Inbox,
}

impl FileRole {
    fn as_str(self) -> &'static str {
        match self {
            FileRole::Managed => "managed",
            FileRole::Linked => "linked",
            FileRole::Inbox => "inbox",
        }
    }
}

/// What a scan observed about one path (store has no dependency on `scan`).
#[derive(Debug, Clone)]
pub struct FoundFileRow {
    pub path: String,
    pub size: i64,
    pub mtime_ms: i64,
    pub dev: i64,
    pub inode: i64,
    pub dataless: bool,
    pub where_from: Option<String>,
    pub role: FileRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    New,
    /// Same size + mtime + inode: hashing can be skipped.
    Unchanged,
    Modified,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileRecord {
    pub id: i64,
    pub path: String,
    pub blob_sha: Option<String>,
    pub size: i64,
    pub mtime_ms: i64,
    pub dev: i64,
    pub inode: i64,
    pub state: String,
    pub dataless: bool,
    pub where_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlobRef {
    pub sha256: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DupGroup {
    pub sha: String,
    pub size: i64,
    pub paths: Vec<String>,
}

impl DupGroup {
    /// Bytes that would be freed by keeping a single copy.
    pub fn wasted_bytes(&self) -> i64 {
        self.size * (self.paths.len() as i64 - 1).max(0)
    }
}

const FILE_COLS: &str = "id, path, blob_sha, COALESCE(size,0), COALESCE(mtime,0), \
    COALESCE(dev,0), COALESCE(inode,0), state, dataless, where_from";

fn file_from_row(r: &Row) -> rusqlite::Result<FileRecord> {
    Ok(FileRecord {
        id: r.get(0)?,
        path: r.get(1)?,
        blob_sha: r.get(2)?,
        size: r.get(3)?,
        mtime_ms: r.get(4)?,
        dev: r.get(5)?,
        inode: r.get(6)?,
        state: r.get(7)?,
        dataless: r.get::<_, i64>(8)? != 0,
        where_from: r.get(9)?,
    })
}

pub struct Files<'a> {
    pub(crate) store: &'a Store,
}

impl Files<'_> {
    /// Insert or refresh a row for `f.path`; reports whether content may have changed.
    /// A modified file loses its blob link so `needing_hash` picks it up again.
    pub fn upsert_found(&self, f: &FoundFileRow) -> Result<(i64, Change)> {
        let now = now_ms();
        self.store.with_conn(|c| {
            let existing: Option<(i64, i64, i64, i64)> = c
                .query_row(
                    "SELECT id, COALESCE(size,-1), COALESCE(mtime,-1), COALESCE(inode,-1) \
                     FROM files WHERE path = ?1",
                    [&f.path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            match existing {
                None => {
                    c.execute(
                        "INSERT INTO files (path, size, mtime, dev, inode, role, state, dataless, \
                         where_from, first_seen, last_seen) \
                         VALUES (?1,?2,?3,?4,?5,?6,'present',?7,?8,?9,?9)",
                        params![
                            f.path,
                            f.size,
                            f.mtime_ms,
                            f.dev,
                            f.inode,
                            f.role.as_str(),
                            f.dataless as i64,
                            f.where_from,
                            now
                        ],
                    )?;
                    Ok((c.last_insert_rowid(), Change::New))
                }
                Some((id, size, mtime, inode)) => {
                    let same = size == f.size && mtime == f.mtime_ms && inode == f.inode;
                    if same {
                        c.execute(
                            "UPDATE files SET state='present', dev=?2, dataless=?3, \
                             where_from=COALESCE(?4, where_from), last_seen=?5 WHERE id=?1",
                            params![id, f.dev, f.dataless as i64, f.where_from, now],
                        )?;
                        Ok((id, Change::Unchanged))
                    } else {
                        c.execute(
                            "UPDATE files SET size=?2, mtime=?3, dev=?4, inode=?5, dataless=?6, \
                             where_from=COALESCE(?7, where_from), state='present', \
                             blob_sha=NULL, last_seen=?8 WHERE id=?1",
                            params![
                                id,
                                f.size,
                                f.mtime_ms,
                                f.dev,
                                f.inode,
                                f.dataless as i64,
                                f.where_from,
                                now
                            ],
                        )?;
                        Ok((id, Change::Modified))
                    }
                }
            }
        })
    }

    /// Link a file to its content hash, creating the blob row if needed.
    pub fn set_hash(&self, file_id: i64, sha: &str) -> Result<()> {
        self.store.with_conn(|c| {
            let size: i64 = c.query_row(
                "SELECT COALESCE(size,0) FROM files WHERE id=?1",
                [file_id],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT OR IGNORE INTO blobs (sha256, size) VALUES (?1, ?2)",
                params![sha, size],
            )?;
            c.execute(
                "UPDATE files SET blob_sha=?2 WHERE id=?1",
                params![file_id, sha],
            )?;
            Ok(())
        })
    }

    /// Mark present files under any of `under` (directory paths) that are not in
    /// `seen_ids` as missing. Files outside `under` are untouched. Returns rows changed.
    pub fn mark_missing_except(&self, seen_ids: &[i64], under: &[String]) -> Result<usize> {
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS scan_seen (id INTEGER PRIMARY KEY); \
                 DELETE FROM scan_seen;",
            )?;
            {
                let mut ins = tx.prepare("INSERT OR IGNORE INTO scan_seen (id) VALUES (?1)")?;
                for id in seen_ids {
                    ins.execute([id])?;
                }
            }
            let mut n = 0;
            for root in under {
                let sep = std::path::MAIN_SEPARATOR;
                let prefix = format!("{}{sep}", root.trim_end_matches(sep));
                n += tx.execute(
                    "UPDATE files SET state='missing' WHERE state='present' \
                     AND substr(path,1,length(?1)) = ?1 \
                     AND id NOT IN (SELECT id FROM scan_seen)",
                    [&prefix],
                )?;
            }
            tx.execute_batch("DELETE FROM scan_seen")?;
            tx.commit()?;
            Ok(n)
        })
    }

    /// Present, non-placeholder files with no blob yet.
    pub fn needing_hash(&self) -> Result<Vec<FileRecord>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {FILE_COLS} FROM files \
                 WHERE state='present' AND dataless=0 AND blob_sha IS NULL ORDER BY id"
            ))?;
            Ok(st
                .query_map([], file_from_row)?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Present files that point at blob `sha`.
    pub fn by_blob(&self, sha: &str) -> Result<Vec<FileRecord>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {FILE_COLS} FROM files WHERE blob_sha=?1 AND state='present' ORDER BY path"
            ))?;
            Ok(st
                .query_map([sha], file_from_row)?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn by_path(&self, path: &str) -> Result<Option<FileRecord>> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                &format!("SELECT {FILE_COLS} FROM files WHERE path=?1"),
                [path],
                file_from_row,
            )
            .optional()?)
        })
    }
}

pub struct Blobs<'a> {
    pub(crate) store: &'a Store,
}

impl Blobs<'_> {
    pub fn ensure(&self, sha: &str, size: i64) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO blobs (sha256, size) VALUES (?1, ?2)",
                params![sha, size],
            )?;
            Ok(())
        })
    }

    /// Blobs with more than one present file, biggest waste first.
    pub fn duplicate_groups(&self) -> Result<Vec<DupGroup>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT b.sha256, b.size, f.path FROM blobs b \
                 JOIN files f ON f.blob_sha = b.sha256 AND f.state='present' \
                 WHERE b.sha256 IN (SELECT blob_sha FROM files WHERE state='present' \
                     AND blob_sha IS NOT NULL GROUP BY blob_sha HAVING COUNT(*) > 1) \
                 ORDER BY b.sha256, f.path",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut map: BTreeMap<String, DupGroup> = BTreeMap::new();
            for row in rows {
                let (sha, size, path) = row?;
                map.entry(sha.clone())
                    .or_insert(DupGroup {
                        sha,
                        size,
                        paths: vec![],
                    })
                    .paths
                    .push(path);
            }
            let mut v: Vec<DupGroup> = map.into_values().collect();
            v.sort_by_key(|g| std::cmp::Reverse(g.wasted_bytes()));
            Ok(v)
        })
    }

    /// Blobs not yet inspected (`page_count` NULL) that still have a present file.
    pub fn list_unprocessed(&self, limit: usize) -> Result<Vec<BlobRef>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT sha256, size FROM blobs WHERE page_count IS NULL \
                 AND EXISTS (SELECT 1 FROM files f WHERE f.blob_sha = blobs.sha256 \
                             AND f.state='present') \
                 ORDER BY sha256 LIMIT ?1",
            )?;
            Ok(st
                .query_map([limit as i64], |r| {
                    Ok(BlobRef {
                        sha256: r.get(0)?,
                        size: r.get(1)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, size: i64, mtime: i64, inode: i64) -> FoundFileRow {
        FoundFileRow {
            path: path.into(),
            size,
            mtime_ms: mtime,
            dev: 1,
            inode,
            dataless: false,
            where_from: None,
            role: FileRole::Linked,
        }
    }

    #[test]
    fn upsert_change_detection() {
        let s = Store::open_in_memory().unwrap();
        let f = s.files();
        let (id, ch) = f.upsert_found(&row("/a/x.pdf", 10, 5, 7)).unwrap();
        assert_eq!(ch, Change::New);
        f.set_hash(id, "aa").unwrap();
        let (id2, ch) = f.upsert_found(&row("/a/x.pdf", 10, 5, 7)).unwrap();
        assert_eq!((id2, ch), (id, Change::Unchanged));
        assert!(f.needing_hash().unwrap().is_empty());
        let (_, ch) = f.upsert_found(&row("/a/x.pdf", 11, 6, 7)).unwrap();
        assert_eq!(ch, Change::Modified);
        assert_eq!(f.needing_hash().unwrap().len(), 1);
    }

    #[test]
    fn dataless_never_needs_hash() {
        let s = Store::open_in_memory().unwrap();
        let mut r = row("/icloud/x.pdf", 10, 5, 7);
        r.dataless = true;
        s.files().upsert_found(&r).unwrap();
        assert!(s.files().needing_hash().unwrap().is_empty());
    }

    #[test]
    fn missing_scoped_to_roots() {
        // Paths in the platform's own form: the root prefix is matched with its separator.
        let p = |s: &str| s.replace('/', std::path::MAIN_SEPARATOR_STR);
        let s = Store::open_in_memory().unwrap();
        let f = s.files();
        let (a, _) = f.upsert_found(&row(&p("/r1/a.pdf"), 1, 1, 1)).unwrap();
        f.upsert_found(&row(&p("/r1/b.pdf"), 1, 1, 2)).unwrap();
        f.upsert_found(&row(&p("/r2/c.pdf"), 1, 1, 3)).unwrap();
        let n = f.mark_missing_except(&[a], &[p("/r1")]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(f.by_path(&p("/r1/b.pdf")).unwrap().unwrap().state, "missing");
        assert_eq!(f.by_path(&p("/r2/c.pdf")).unwrap().unwrap().state, "present");
        // reappearing flips back to present
        f.upsert_found(&row(&p("/r1/b.pdf"), 1, 1, 2)).unwrap();
        assert_eq!(f.by_path(&p("/r1/b.pdf")).unwrap().unwrap().state, "present");
    }

    #[test]
    fn duplicates_and_unprocessed() {
        let s = Store::open_in_memory().unwrap();
        let (f, b) = (s.files(), s.blobs());
        for (p, i, sha) in [("/a.pdf", 1, "h1"), ("/b.pdf", 2, "h1"), ("/c.pdf", 3, "h2")] {
            let (id, _) = f.upsert_found(&row(p, 100, 1, i)).unwrap();
            f.set_hash(id, sha).unwrap();
        }
        let g = b.duplicate_groups().unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].paths, vec!["/a.pdf", "/b.pdf"]);
        assert_eq!(g[0].wasted_bytes(), 100);
        assert_eq!(f.by_blob("h1").unwrap().len(), 2);
        assert_eq!(b.list_unprocessed(10).unwrap().len(), 2);
        assert_eq!(b.list_unprocessed(1).unwrap().len(), 1);
        b.ensure("h3", 5).unwrap();
        assert_eq!(
            b.list_unprocessed(10).unwrap().len(),
            2,
            "no present file for h3"
        );
    }
}
