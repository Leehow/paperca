//! Journaled moves for the Downloads organizer (DESIGN §6.7): into the library, into the
//! Trash, and back (undo).
//!
//! * **Into the library**: on the same volume an exclusive `rename(2)` (atomic, nothing is
//!   copied); across volumes the journaled, verified copy of [`super::copy_into_library`]
//!   followed by moving the original to the Trash. Never an unlink.
//! * **Into the Trash**: `NSFileManager trashItemAtURL`, so Finder can put it back too; on
//!   Windows the Recycle Bin (`SHFileOperationW` with undo), so Explorer can restore it too.
//! * **Undo**: the file goes back to where it was, if it is unchanged (same bytes) and that
//!   place is still free.

use super::copy::{exists, found_row, free_destination, fsync_dir, io_err, rename_exclusive, sha_of};
use super::naming::NameParts;
use crate::{Error, Result};
use paperca_store::{MoveKind, MoveRow, Store};
use std::path::{Path, PathBuf};

/// What a move into the library did.
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    pub move_id: i64,
    pub to: PathBuf,
}

#[cfg(unix)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

/// Same drive or share: the volume part of the resolved paths (`\\?\C:`, `\\?\UNC\srv\share`).
#[cfg(windows)]
fn same_volume(a: &Path, b: &Path) -> bool {
    let vol = |p: &Path| {
        std::fs::canonicalize(p)
            .ok()
            .and_then(|c| c.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase()))
    };
    matches!((vol(a), vol(b)), (Some(x), Some(y)) if x == y)
}

/// Move `src` (blob `sha`) into the library under `root`, named from `parts`.
pub fn move_into_library(store: &Store, root: &Path, src: &Path, sha: &str, parts: &NameParts) -> Result<Moved> {
    std::fs::create_dir_all(root).map_err(|e| io_err("create", root, e))?;
    if sha_of(src)? != sha {
        return Err(Error::Msg(format!("{} changed since it was scanned; scan again first", src.display())));
    }
    if !same_volume(src, root) {
        let to = super::copy_into_library(store, root, src, sha, parts)?;
        let t = trash_file(store, src, sha)?;
        return Ok(Moved { move_id: t, to });
    }
    let dest = free_destination(store, root, parts)?;
    let folder = dest.parent().ok_or_else(|| Error::Msg("destination has no folder".into()))?;
    std::fs::create_dir_all(folder).map_err(|e| io_err("create", folder, e))?;
    let from = src.to_string_lossy().into_owned();
    let id = store.moves().plan(MoveKind::Move, sha, &from, &dest.to_string_lossy())?;
    match rename_exclusive(src, &dest).and_then(|_| fsync_dir(folder)).and_then(|_| found_row(&dest)) {
        Ok(row) => {
            store.moves().commit_move(id, &from, &row)?;
            Ok(Moved { move_id: id, to: dest })
        }
        Err(e) => {
            let _ = store.moves().fail(id);
            Err(e)
        }
    }
}

#[cfg(target_os = "macos")]
fn system_trash(p: &Path) -> Result<PathBuf> {
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let s = p.to_str().ok_or_else(|| Error::Msg("path is not valid UTF-8".into()))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(s));
    let mut out: Option<Retained<NSURL>> = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut out))
        .map_err(|e| io_err("move to the Trash", p, e.localizedDescription()))?;
    let at = out.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()));
    at.ok_or_else(|| Error::Msg(format!("the Trash did not say where {} went", p.display())))
}

#[cfg(windows)]
fn system_trash(p: &Path) -> Result<PathBuf> {
    super::recycle::recycle(p).map_err(|e| io_err("move to the Recycle Bin", p, e))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_trash(p: &Path) -> Result<PathBuf> {
    Err(io_err("move to the Trash", p, "only available on macOS and Windows"))
}

/// Move `path` (blob `sha`) to the Trash. Returns the journal row id.
pub fn trash_file(store: &Store, path: &Path, sha: &str) -> Result<i64> {
    let from = path.to_string_lossy().into_owned();
    let id = store.moves().plan(MoveKind::Trash, sha, &from, "")?;
    match system_trash(path) {
        Ok(at) => {
            store.moves().commit_trash(id, &from, &at.to_string_lossy())?;
            Ok(id)
        }
        Err(e) => {
            let _ = store.moves().fail(id);
            Err(e)
        }
    }
}

/// Put a committed move or trash back where the file was.
pub fn undo(store: &Store, row: &MoveRow) -> Result<PathBuf> {
    if row.phase != "committed" || row.undone_at.is_some() || !matches!(row.kind.as_str(), "move" | "trash") {
        return Err(Error::Msg("this move cannot be undone".into()));
    }
    let (at, back) = (Path::new(&row.to_path), PathBuf::from(&row.from_path));
    if !exists(at) {
        return Err(Error::Msg(format!("{} is no longer there", at.display())));
    }
    if sha_of(at)? != row.sha256 {
        return Err(Error::Msg(format!("{} was changed after the move; leaving it", at.display())));
    }
    if let Some(dir) = back.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("create", dir, e))?;
    }
    rename_exclusive(at, &back)?;
    // The Recycle Bin's entry for it would now point at nothing.
    #[cfg(windows)]
    if row.kind == "trash" {
        super::recycle::forget(at);
    }
    store.moves().commit_undo(row.id, &found_row(&back)?)?;
    Ok(back)
}

/// Finish or roll back `planned` moves and trashes (a crash between plan and commit).
/// Returns `(completed, rolled_back)`.
pub fn recover_planned_moves(store: &Store) -> Result<(usize, usize)> {
    let (mut done, mut back) = (0, 0);
    for row in store.moves().planned()? {
        let src = Path::new(&row.from_path);
        match row.kind.as_str() {
            "move" => {
                let dest = Path::new(&row.to_path);
                if !exists(src) && exists(dest) && sha_of(dest).is_ok_and(|h| h == row.sha256) {
                    store.moves().commit_move(row.id, &row.from_path, &found_row(dest)?)?;
                    done += 1;
                } else {
                    store.moves().fail(row.id)?;
                    back += 1;
                }
            }
            "trash" => {
                if exists(src) {
                    store.moves().fail(row.id)?;
                    back += 1;
                } else {
                    // It reached the Trash; where exactly was not recorded.
                    store.moves().commit_trash(row.id, &row.from_path, "")?;
                    done += 1;
                }
            }
            _ => {}
        }
    }
    Ok((done, back))
}

#[cfg(test)]
mod tests {
    use super::*;
    use paperca_store::FileRole;
    use std::fs;

    fn setup() -> (Store, PathBuf, PathBuf, PathBuf, String) {
        let base = std::env::temp_dir().join(format!("paperca-moves-{}-{}", std::process::id(), rand_suffix()));
        let (dl, lib) = (base.join("Downloads"), base.join("Papers"));
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(&lib).unwrap();
        let src = dl.join("1-s2.0-S1047-main.pdf");
        fs::write(&src, b"%PDF-1.7 a paper").unwrap();
        let sha = paperca_scan::hash_file(&src).unwrap();
        let s = Store::open_in_memory().unwrap();
        let mut row = found_row(&src).unwrap();
        row.role = FileRole::Linked;
        let (id, _) = s.files().upsert_found(&row).unwrap();
        s.files().set_hash(id, &sha).unwrap();
        (s, base, src, lib, sha)
    }

    fn rand_suffix() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64
    }

    fn parts() -> NameParts {
        NameParts { title: Some("It's noisy out there".into()), year: Some(2021), first_author_family: Some("Frangakis".into()), fallback_stem: "x".into() }
    }

    #[test]
    fn move_in_and_undo() {
        let (s, base, src, lib, sha) = setup();
        let m = move_into_library(&s, &lib, &src, &sha, &parts()).unwrap();
        assert!(!src.exists() && m.to.exists());
        assert!(m.to.starts_with(lib.join("2021")));
        let f = s.files().by_path(&m.to.to_string_lossy()).unwrap().unwrap();
        assert_eq!(f.blob_sha.as_deref(), Some(sha.as_str()));
        assert!(s.icloud().has_managed_copy(&sha).unwrap(), "now a library file");
        assert!(s.files().by_path(&src.to_string_lossy()).unwrap().is_none(), "the row followed the file");
        assert_eq!(s.moves().recent_moves(0).unwrap().len(), 1);

        let row = s.moves().get(m.move_id).unwrap().unwrap();
        assert_eq!(undo(&s, &row).unwrap(), src);
        assert!(src.exists() && !m.to.exists());
        assert!(s.files().by_path(&src.to_string_lossy()).unwrap().is_some());
        assert!(!s.icloud().has_managed_copy(&sha).unwrap(), "an ordinary file again");
        assert!(s.moves().recent_moves(0).unwrap().is_empty());
        assert!(undo(&s, &s.moves().get(m.move_id).unwrap().unwrap()).is_err(), "only once");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn a_changed_file_is_not_moved_or_put_back() {
        let (s, base, src, lib, sha) = setup();
        fs::write(&src, b"%PDF-1.7 edited since the scan").unwrap();
        assert!(move_into_library(&s, &lib, &src, &sha, &parts()).is_err());
        assert!(src.exists());
        fs::write(&src, b"%PDF-1.7 a paper").unwrap();
        let m = move_into_library(&s, &lib, &src, &sha, &parts()).unwrap();
        fs::write(&m.to, b"%PDF-1.7 annotated in the library").unwrap();
        assert!(undo(&s, &s.moves().get(m.move_id).unwrap().unwrap()).is_err());
        assert!(m.to.exists() && !src.exists());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn interrupted_moves_are_finished_or_rolled_back() {
        let (s, base, src, lib, sha) = setup();
        // crashed after the rename: finish
        let dest = lib.join("2021/Frangakis2021-x.pdf");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let id = s.moves().plan(MoveKind::Move, &sha, &src.to_string_lossy(), &dest.to_string_lossy()).unwrap();
        fs::rename(&src, &dest).unwrap();
        // crashed before the rename: roll back
        let other = base.join("Downloads/b.pdf");
        fs::write(&other, b"x").unwrap();
        let id2 = s.moves().plan(MoveKind::Move, "sha-b", &other.to_string_lossy(), &lib.join("b.pdf").to_string_lossy()).unwrap();
        assert_eq!(recover_planned_moves(&s).unwrap(), (1, 1));
        assert_eq!(s.moves().get(id).unwrap().unwrap().phase, "committed");
        assert_eq!(s.moves().get(id2).unwrap().unwrap().phase, "failed");
        assert!(s.files().by_path(&dest.to_string_lossy()).unwrap().is_some());
        let _ = fs::remove_dir_all(base);
    }

    /// Uses the real Trash (a file this test creates). Run with `--ignored`.
    #[test]
    #[ignore]
    fn trash_and_put_back() {
        let (s, base, src, _lib, sha) = setup();
        let id = trash_file(&s, &src, &sha).unwrap();
        let row = s.moves().get(id).unwrap().unwrap();
        assert!(!src.exists() && Path::new(&row.to_path).exists(), "{row:?}");
        assert_eq!(s.files().by_path(&src.to_string_lossy()).unwrap().unwrap().state, "moved_away");
        assert_eq!(undo(&s, &row).unwrap(), src);
        assert!(src.exists() && !Path::new(&row.to_path).exists());
        assert_eq!(s.files().by_path(&src.to_string_lossy()).unwrap().unwrap().state, "present");
        let _ = fs::remove_dir_all(base);
    }
}
