//! The file-operation journal (`moves`, DESIGN §6.7): every move or copy is written as
//! `planned` before any bytes move and closed as `committed` (or `failed`) afterwards, so a
//! crash leaves a row that startup recovery can finish or roll back.

use crate::files::FoundFileRow;
use crate::{Result, Store};
use rusqlite::{OptionalExtension, Row, params};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    Move,
    Copy,
    /// Into the Trash (`to_path` becomes where the Trash put it).
    Trash,
}

impl MoveKind {
    fn as_str(self) -> &'static str {
        match self {
            MoveKind::Move => "move",
            MoveKind::Copy => "copy",
            MoveKind::Trash => "trash",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MoveRow {
    pub id: i64,
    pub sha256: String,
    pub from_path: String,
    pub to_path: String,
    /// `move` | `copy`
    pub kind: String,
    /// `planned` | `copied` | `committed` | `failed`
    pub phase: String,
    /// Unix ms of the last phase change.
    pub at: i64,
    pub undone_at: Option<i64>,
}

const COLS: &str = "id, sha256, from_path, to_path, kind, phase, at, undone_at";

fn from_row(r: &Row) -> rusqlite::Result<MoveRow> {
    Ok(MoveRow {
        id: r.get(0)?,
        sha256: r.get(1)?,
        from_path: r.get(2)?,
        to_path: r.get(3)?,
        kind: r.get(4)?,
        phase: r.get(5)?,
        at: r.get(6)?,
        undone_at: r.get(7)?,
    })
}

/// A present PDF in a folder the organizer watches, with what the library knows about it.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchedFile {
    pub path: String,
    pub sha256: Option<String>,
    pub size: i64,
    pub mtime_ms: i64,
    pub work_id: Option<i64>,
    /// A present file of the same bytes already in the library folder (`managed`).
    pub library_copy: Option<String>,
    /// The work's record was checked against this PDF's first pages (metadata stage).
    pub verified: bool,
}

pub struct Moves<'a> {
    pub(crate) store: &'a Store,
}

impl Moves<'_> {
    /// Write the intent before touching the filesystem.
    pub fn plan(&self, kind: MoveKind, sha: &str, from: &str, to: &str) -> Result<i64> {
        self.store.with_conn(|c| {
            c.execute(
                "INSERT INTO moves (sha256, from_path, to_path, phase, at, kind) \
                 VALUES (?1,?2,?3,'planned',?4,?5)",
                params![sha, from, to, now_ms(), kind.as_str()],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Rows still `planned`: the process died between plan and commit.
    pub fn planned(&self) -> Result<Vec<MoveRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM moves WHERE phase='planned' ORDER BY id"))?;
            Ok(st.query_map([], from_row)?.collect::<std::result::Result<_, _>>()?)
        })
    }

    pub fn get(&self, id: i64) -> Result<Option<MoveRow>> {
        self.store.with_conn(|c| {
            Ok(c.query_row(&format!("SELECT {COLS} FROM moves WHERE id=?1"), [id], from_row)
                .optional()?)
        })
    }

    /// Destinations the journal has claimed (any phase but `failed`): a new copy must not reuse them.
    pub fn claimed_destination(&self, to_path: &str) -> Result<bool> {
        self.store.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM moves WHERE to_path=?1 AND phase IN ('planned','copied','committed'))",
                [to_path],
                |r| r.get::<_, i64>(0),
            )? != 0)
        })
    }

    /// Close a copy: register the new path as a `managed` file of blob `sha` and mark the
    /// journal row `committed`, in one transaction. Idempotent.
    pub fn commit_copy(&self, id: i64, sha: &str, f: &FoundFileRow) -> Result<()> {
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO blobs (sha256, size) VALUES (?1, ?2)",
                params![sha, f.size],
            )?;
            tx.execute(
                "INSERT INTO files (path, blob_sha, size, mtime, dev, inode, role, state, dataless, \
                 where_from, first_seen, last_seen) \
                 VALUES (?1,?2,?3,?4,?5,?6,'managed','present',0,?7,?8,?8) \
                 ON CONFLICT(path) DO UPDATE SET blob_sha=?2, size=?3, mtime=?4, dev=?5, inode=?6, \
                 role='managed', state='present', dataless=0, where_from=COALESCE(?7, where_from), \
                 last_seen=?8",
                params![f.path, sha, f.size, f.mtime_ms, f.dev, f.inode, f.where_from, now],
            )?;
            tx.execute("UPDATE moves SET phase='committed', at=?2 WHERE id=?1", params![id, now])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Close a move: the file row follows the file to its new path (now `managed`, in the
    /// library) and the journal row is `committed`, in one transaction.
    pub fn commit_move(&self, id: i64, from: &str, f: &FoundFileRow) -> Result<()> {
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "UPDATE files SET path=?2, role='managed', size=?3, mtime=?4, dev=?5, inode=?6, state='present', \
                 last_seen=?7 WHERE path=?1",
                params![from, f.path, f.size, f.mtime_ms, f.dev, f.inode, now],
            )?;
            tx.execute("UPDATE moves SET phase='committed', at=?2 WHERE id=?1", params![id, now])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Close a move to the Trash: record where the Trash put the file, and the file row is
    /// `moved_away` (it is no longer where it was).
    pub fn commit_trash(&self, id: i64, from: &str, trash_path: &str) -> Result<()> {
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("UPDATE files SET state='moved_away', last_seen=?2 WHERE path=?1", params![from, now])?;
            tx.execute(
                "UPDATE moves SET phase='committed', to_path=?2, at=?3 WHERE id=?1",
                params![id, trash_path, now],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Record that a committed move or trash was put back: the file is at `from_path` again,
    /// as an ordinary (`linked`) file.
    pub fn commit_undo(&self, id: i64, f: &FoundFileRow) -> Result<()> {
        let now = now_ms();
        self.store.with_conn(|c| {
            let tx = c.unchecked_transaction()?;
            let (kind, to): (String, String) =
                tx.query_row("SELECT kind, to_path FROM moves WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let at = if kind == "trash" { f.path.clone() } else { to };
            tx.execute(
                "UPDATE files SET path=?2, role='linked', size=?3, mtime=?4, dev=?5, inode=?6, state='present', \
                 last_seen=?7 WHERE path=?1",
                params![at, f.path, f.size, f.mtime_ms, f.dev, f.inode, now],
            )?;
            tx.execute("UPDATE moves SET undone_at=?2 WHERE id=?1", params![id, now])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Present, downloaded (not iCloud-only) PDFs whose path starts with `prefix` (a folder
    /// path ending in `/`), oldest first. The caller keeps the direct children it wants.
    pub fn watched_files(&self, prefix: &str) -> Result<Vec<WatchedFile>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT f.path, f.blob_sha, COALESCE(f.size, 0), COALESCE(f.mtime, 0), b.work_id, \
                   (SELECT g.path FROM files g WHERE g.blob_sha = f.blob_sha AND g.role = 'managed' \
                      AND g.state = 'present' AND g.path != f.path ORDER BY g.id LIMIT 1), \
                   COALESCE(b.meta_verified, 0) \
                 FROM files f LEFT JOIN blobs b ON b.sha256 = f.blob_sha \
                 WHERE f.state = 'present' AND f.dataless = 0 AND f.role != 'managed' \
                   AND substr(f.path, 1, length(?1)) = ?1 \
                 ORDER BY f.mtime, f.id",
            )?;
            Ok(st
                .query_map([prefix], |r| {
                    Ok(WatchedFile {
                        path: r.get(0)?,
                        sha256: r.get(1)?,
                        size: r.get(2)?,
                        mtime_ms: r.get(3)?,
                        work_id: r.get(4)?,
                        library_copy: r.get(5)?,
                        verified: r.get::<_, i64>(6)? != 0,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Committed moves and trashes from `since_ms` on that were not undone, newest first.
    pub fn recent_moves(&self, since_ms: i64) -> Result<Vec<MoveRow>> {
        self.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {COLS} FROM moves WHERE kind IN ('move','trash') AND phase='committed' \
                 AND undone_at IS NULL AND at >= ?1 ORDER BY id DESC"
            ))?;
            Ok(st.query_map([since_ms], from_row)?.collect::<std::result::Result<_, _>>()?)
        })
    }

    /// Roll back: the destination is gone or was never completed. The source was never touched.
    pub fn fail(&self, id: i64) -> Result<()> {
        self.store.with_conn(|c| {
            c.execute("UPDATE moves SET phase='failed', at=?2 WHERE id=?1", params![id, now_ms()])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileRole;

    #[test]
    fn plan_commit_and_fail() {
        let s = Store::open_in_memory().unwrap();
        let m = s.moves();
        let a = m.plan(MoveKind::Copy, "sha", "/src/a.pdf", "/lib/a.pdf").unwrap();
        let b = m.plan(MoveKind::Copy, "sha2", "/src/b.pdf", "/lib/b.pdf").unwrap();
        assert_eq!(m.planned().unwrap().len(), 2);
        assert!(m.claimed_destination("/lib/a.pdf").unwrap());
        let f = FoundFileRow {
            path: "/lib/a.pdf".into(),
            size: 5,
            mtime_ms: 1,
            dev: 1,
            inode: 9,
            dataless: false,
            where_from: Some("https://x".into()),
            role: FileRole::Managed,
        };
        m.commit_copy(a, "sha", &f).unwrap();
        m.fail(b).unwrap();
        assert!(m.planned().unwrap().is_empty());
        assert!(!m.claimed_destination("/lib/b.pdf").unwrap(), "failed rows release the name");
        assert_eq!(m.get(a).unwrap().unwrap().phase, "committed");
        assert_eq!(m.get(a).unwrap().unwrap().kind, "copy");
        assert_eq!(m.get(b).unwrap().unwrap().phase, "failed");
        let rec = s.files().by_path("/lib/a.pdf").unwrap().unwrap();
        assert_eq!(rec.blob_sha.as_deref(), Some("sha"));
        assert!(s.icloud().has_managed_copy("sha").unwrap());
        m.commit_copy(a, "sha", &f).unwrap();
    }
}
