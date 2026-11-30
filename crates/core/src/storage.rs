//! What the data directory holds, by kind, for the settings page (docs/SPACE.md §3). Reading
//! sizes is all this offers, plus emptying the web cache (a pure cache, see `webpage`).
//! Figures stay with their papers (only orphans are removed, see `figures`). Models, parsed text and database backups are deliberately not removable from here: those
//! are deleted one by one with the user's say-so.

use crate::library::Library;
use crate::webpage::path_size;
use serde::Serialize;
use std::path::Path;

/// One kind of thing in the data directory.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StorageItem {
    /// `models`, `web-cache`, `parsed`, `figures`, `index`, `db`, `backups`.
    pub id: String,
    pub bytes: u64,
}

/// Sizes of the data directory's parts, in the order the settings page lists them.
pub fn storage_usage(data_dir: &Path) -> Vec<StorageItem> {
    let item = |id: &str, bytes: u64| StorageItem { id: id.into(), bytes };
    let (mut db, mut backups) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(data_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("paperca.db.before-") {
                backups += path_size(&e.path());
            } else if name == "paperca.db" || name.starts_with("paperca.db-") {
                // the database and its write-ahead log / shared-memory files
                db += path_size(&e.path());
            }
        }
    }
    let dir = |n: &str| path_size(&data_dir.join(n));
    vec![
        item("models", dir("models")),
        item("web-cache", dir("web-cache")),
        item("parsed", dir("parsed")),
        item("figures", dir("figures")),
        item("index", dir("index")),
        item("db", db),
        item("backups", backups),
    ]
}

impl Library {
    /// Sizes of the data directory's parts.
    pub fn storage_usage(&self) -> Vec<StorageItem> {
        storage_usage(self.data_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_by_kind() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("web-cache/pdf-x")).unwrap();
        std::fs::write(p.join("web-cache/a.pdf"), [0u8; 100]).unwrap();
        std::fs::write(p.join("web-cache/pdf-x/pages.jsonl"), [0u8; 50]).unwrap();
        std::fs::create_dir_all(p.join("figures/ab")).unwrap();
        std::fs::write(p.join("figures/ab/1.jpg"), [0u8; 20]).unwrap();
        std::fs::write(p.join("paperca.db"), [0u8; 10]).unwrap();
        std::fs::write(p.join("paperca.db-wal"), [0u8; 5]).unwrap();
        std::fs::write(p.join("paperca.db.before-x-20261029"), [0u8; 7]).unwrap();
        let get = |id: &str| storage_usage(p).into_iter().find(|i| i.id == id).unwrap().bytes;
        assert_eq!(get("web-cache"), 150);
        assert_eq!(get("db"), 15);
        assert_eq!(get("backups"), 7);
        assert_eq!(get("figures"), 20);
        assert_eq!(get("models"), 0);
    }
}
