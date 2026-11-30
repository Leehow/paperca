//! Copy a file into the library, journaled (DESIGN §6.7), never deleting anything but the
//! app's own half-written scratch file.
//!
//! plan row (`moves`, kind `copy`, phase `planned`) -> `copyfile(3)` with all metadata and
//! xattrs to a hidden `.<name>.part` next to the destination -> fsync -> verify SHA-256 ->
//! exclusive rename to the real name -> fsync the folder -> register the copy as a `managed`
//! file of the same blob and mark the row `committed` (one transaction).
//! The source is only ever read.

use super::naming::{NameParts, candidate_file_name, library_name};
use crate::{Error, Result};
use paperca_store::{FileRole, FoundFileRow, MoveKind, Store};
use std::path::{Path, PathBuf};

/// `COPYFILE_ACL | COPYFILE_STAT | COPYFILE_XATTR | COPYFILE_DATA` (the header's `COPYFILE_ALL`).
#[cfg(target_os = "macos")]
const COPYFILE_ALL: libc::copyfile_flags_t =
    libc::COPYFILE_ACL | libc::COPYFILE_STAT | libc::COPYFILE_XATTR | libc::COPYFILE_DATA;

/// Prefixes of xattrs that bind a file to iCloud's file provider; they must not follow a copy
/// out of iCloud Drive.
#[cfg(unix)]
const PROVIDER_XATTR_PREFIXES: &[&str] = &["com.apple.fileprovider.", "com.apple.icloud."];

pub(super) fn io_err(what: &str, p: &Path, e: impl std::fmt::Display) -> Error {
    Error::Msg(format!("{what} {}: {e}", p.display()))
}

#[cfg(target_os = "macos")]
fn cstr(p: &Path) -> Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| Error::Msg("path contains a NUL byte".into()))
}

/// Hidden scratch name next to `dest`.
pub fn scratch_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dest.with_file_name(format!(".{name}.part"))
}

/// `copyfile(3)` with data, stat, ACLs and xattrs.
#[cfg(target_os = "macos")]
pub fn copy_with_metadata(src: &Path, dst: &Path) -> Result<()> {
    let (s, d) = (cstr(src)?, cstr(dst)?);
    // SAFETY: both pointers are valid NUL-terminated strings; a null state is allowed.
    let rc = unsafe { libc::copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), COPYFILE_ALL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io_err("copyfile to", dst, std::io::Error::last_os_error()))
    }
}

/// Elsewhere `std::fs::copy`; on Windows that is `CopyFileExW`, which also copies the
/// attributes and alternate data streams (the download's `Zone.Identifier`).
#[cfg(not(target_os = "macos"))]
pub fn copy_with_metadata(src: &Path, dst: &Path) -> Result<()> {
    std::fs::copy(src, dst).map(|_| ()).map_err(|e| io_err("copy to", dst, e))
}

/// Rename that fails instead of replacing an existing destination.
pub(super) fn rename_exclusive(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let (f, t) = (cstr(from)?, cstr(to)?);
        // SAFETY: valid NUL-terminated paths.
        let rc = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
        if rc == 0 { Ok(()) } else { Err(io_err("rename to", to, std::io::Error::last_os_error())) }
    }
    // MoveFileExW without MOVEFILE_REPLACE_EXISTING fails on an existing destination.
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
        use windows::core::HSTRING;
        // SAFETY: two NUL-terminated wide strings that live for the call.
        unsafe { MoveFileExW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str()), MOVE_FILE_FLAGS(0)) }
            .map_err(|e| io_err("rename to", to, e))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        if to.exists() {
            return Err(io_err("rename to", to, "destination exists"));
        }
        std::fs::rename(from, to).map_err(|e| io_err("rename to", to, e))
    }
}

fn fsync_file(p: &Path) -> Result<()> {
    // Windows flushes only a handle opened for writing.
    std::fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(p)
        .and_then(|f| f.sync_all())
        .map_err(|e| io_err("fsync", p, e))
}

#[cfg(unix)]
pub(super) fn fsync_dir(p: &Path) -> Result<()> {
    std::fs::File::open(p)
        .and_then(|f| f.sync_all())
        .map_err(|e| io_err("fsync", p, e))
}

/// NTFS journals its directory entries, and a folder cannot be flushed like a file.
#[cfg(windows)]
pub(super) fn fsync_dir(_p: &Path) -> Result<()> {
    Ok(())
}

/// Remove file-provider xattrs from the copy (best effort; the original is untouched).
#[cfg(not(unix))]
fn strip_provider_xattrs(_p: &Path) {}

/// Remove file-provider xattrs from the copy (best effort; the original is untouched).
#[cfg(unix)]
fn strip_provider_xattrs(p: &Path) {
    let Ok(names) = xattr::list(p) else { return };
    for n in names {
        if let Some(s) = n.to_str()
            && PROVIDER_XATTR_PREFIXES.iter().any(|pre| s.starts_with(pre))
        {
            let _ = xattr::remove(p, &n);
        }
    }
}

pub(super) fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

pub(super) fn found_row(path: &Path) -> Result<FoundFileRow> {
    let f = paperca_scan::stat_found(path).ok_or_else(|| Error::Msg(format!("cannot stat {}", path.display())))?;
    Ok(FoundFileRow {
        path: f.path.to_string_lossy().into_owned(),
        size: f.size as i64,
        mtime_ms: f.mtime_ms,
        dev: f.dev as i64,
        inode: f.inode as i64,
        dataless: false,
        where_from: f.where_from,
        role: FileRole::Managed,
    })
}

pub(super) fn sha_of(p: &Path) -> Result<String> {
    paperca_scan::hash_file(p).map_err(|e| Error::Msg(format!("{e:#}")))
}

/// First free `<root>/<dir>/<stem>[-N].pdf` that neither exists nor is claimed by the journal.
pub(super) fn free_destination(store: &Store, root: &Path, parts: &NameParts) -> Result<PathBuf> {
    let (dir, stem) = library_name(parts);
    let folder = root.join(dir);
    for n in 1..10_000u32 {
        let cand = folder.join(candidate_file_name(&stem, n));
        let taken = exists(&cand)
            || exists(&scratch_path(&cand))
            || store.moves().claimed_destination(&cand.to_string_lossy())?;
        if !taken {
            return Ok(cand);
        }
    }
    Err(Error::Msg(format!("no free file name for {stem}")))
}

/// Copy `src` (blob `sha`) into the library under `root`. Returns the new path.
/// On any failure the journal row is closed as `failed`, the scratch file is removed and the
/// source is left exactly as it was.
pub fn copy_into_library(store: &Store, root: &Path, src: &Path, sha: &str, parts: &NameParts) -> Result<PathBuf> {
    let dest = free_destination(store, root, parts)?;
    let folder = dest.parent().ok_or_else(|| Error::Msg("destination has no folder".into()))?;
    std::fs::create_dir_all(folder).map_err(|e| io_err("create", folder, e))?;

    let move_id = store
        .moves()
        .plan(MoveKind::Copy, sha, &src.to_string_lossy(), &dest.to_string_lossy())?;
    let tmp = scratch_path(&dest);

    let attempt = || -> Result<FoundFileRow> {
        copy_with_metadata(src, &tmp)?;
        strip_provider_xattrs(&tmp);
        fsync_file(&tmp)?;
        let got = sha_of(&tmp)?;
        if got != sha {
            return Err(Error::Msg(format!("copy of {} failed verification (hash mismatch)", src.display())));
        }
        rename_exclusive(&tmp, &dest)?;
        fsync_dir(folder)?;
        found_row(&dest)
    };
    match attempt() {
        Ok(row) => {
            store.moves().commit_copy(move_id, sha, &row)?;
            Ok(dest)
        }
        Err(e) => {
            // Our own half-written scratch file; the source is intact.
            let _ = std::fs::remove_file(&tmp);
            let _ = store.moves().fail(move_id);
            Err(e)
        }
    }
}

/// What startup recovery did with rows left `planned`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Recovery {
    /// The copy had landed; registered and committed.
    pub completed: usize,
    /// The copy never finished; scratch removed, row closed as failed.
    pub rolled_back: usize,
}

/// Finish or roll back `planned` copy rows (a crash between plan and commit).
///
/// * Destination exists and hashes to the planned blob: the rename happened, register it.
/// * Destination exists with other content: not ours; never touched, row closed as failed.
/// * No destination: remove our scratch file if any, close as failed. The source was never modified.
pub fn recover_planned_copies(store: &Store) -> Result<Recovery> {
    let mut rec = Recovery::default();
    for row in store.moves().planned()? {
        if row.kind != "copy" {
            continue;
        }
        let dest = PathBuf::from(&row.to_path);
        let ok = exists(&dest) && sha_of(&dest).map(|h| h == row.sha256).unwrap_or(false);
        if ok {
            let f = found_row(&dest)?;
            store.moves().commit_copy(row.id, &row.sha256, &f)?;
            let _ = std::fs::remove_file(scratch_path(&dest));
            rec.completed += 1;
        } else {
            let _ = std::fs::remove_file(scratch_path(&dest));
            store.moves().fail(row.id)?;
            rec.rolled_back += 1;
        }
    }
    Ok(rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn parts(title: &str) -> NameParts {
        NameParts {
            title: Some(title.into()),
            year: Some(2020),
            first_author_family: Some("Smith".into()),
            fallback_stem: "orig".into(),
        }
    }

    fn setup(content: &[u8]) -> (tempfile::TempDir, PathBuf, PathBuf, String, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("icloud").join("orig.pdf");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, content).unwrap();
        let sha = sha_of(&src).unwrap();
        let root = tmp.path().join("Papers");
        (tmp, src, root, sha, Store::open_in_memory().unwrap())
    }

    #[test]
    fn copy_verifies_registers_and_leaves_source() {
        let (_t, src, root, sha, store) = setup(b"%PDF-1.4 hello");
        #[cfg(unix)]
        {
            xattr::set(&src, "com.apple.metadata:kMDItemWhereFroms", b"keepme").unwrap();
            xattr::set(&src, "com.apple.fileprovider.fpfs#P", b"drop").unwrap();
        }

        let dest = copy_into_library(&store, &root, &src, &sha, &parts("A Title")).unwrap();
        assert_eq!(dest, root.join("2020").join("Smith2020-A-Title.pdf"));
        assert_eq!(fs::read(&dest).unwrap(), b"%PDF-1.4 hello");
        assert!(src.exists(), "the original stays");
        assert!(!scratch_path(&dest).exists());
        // xattrs travel with the copy, except the iCloud binding
        #[cfg(unix)]
        {
            assert_eq!(
                xattr::get(&dest, "com.apple.metadata:kMDItemWhereFroms").unwrap().as_deref(),
                Some(&b"keepme"[..])
            );
            assert!(xattr::get(&dest, "com.apple.fileprovider.fpfs#P").unwrap().is_none());
            assert!(xattr::get(&src, "com.apple.fileprovider.fpfs#P").unwrap().is_some(), "source untouched");
        }

        let rec = store.files().by_path(&dest.to_string_lossy()).unwrap().unwrap();
        assert_eq!(rec.blob_sha.as_deref(), Some(sha.as_str()));
        assert!(store.icloud().has_managed_copy(&sha).unwrap());
        assert!(store.moves().planned().unwrap().is_empty());
        let j = store.moves().get(1).unwrap().unwrap();
        assert_eq!((j.kind.as_str(), j.phase.as_str()), ("copy", "committed"));
        assert_eq!(j.from_path, src.to_string_lossy());
    }

    #[test]
    fn name_collisions_get_numeric_suffixes() {
        let (_t, src, root, sha, store) = setup(b"data");
        let a = copy_into_library(&store, &root, &src, &sha, &parts("Same")).unwrap();
        let b = copy_into_library(&store, &root, &src, &sha, &parts("Same")).unwrap();
        let c = copy_into_library(&store, &root, &src, &sha, &parts("Same")).unwrap();
        let names: Vec<_> = [a, b, c].iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Smith2020-Same.pdf", "Smith2020-Same-2.pdf", "Smith2020-Same-3.pdf"]);
    }

    #[test]
    fn an_existing_unrelated_file_is_never_overwritten() {
        let (_t, src, root, sha, store) = setup(b"data");
        let taken = root.join("2020");
        fs::create_dir_all(&taken).unwrap();
        fs::write(taken.join("Smith2020-X.pdf"), b"someone else's").unwrap();
        let d = copy_into_library(&store, &root, &src, &sha, &parts("X")).unwrap();
        assert!(d.ends_with("Smith2020-X-2.pdf"));
        assert_eq!(fs::read(taken.join("Smith2020-X.pdf")).unwrap(), b"someone else's");
    }

    #[test]
    fn hash_mismatch_fails_cleanly() {
        let (_t, src, root, _sha, store) = setup(b"data");
        let err = copy_into_library(&store, &root, &src, "deadbeef", &parts("Bad")).unwrap_err();
        assert!(err.to_string().contains("verification"), "{err}");
        assert!(!root.join("2020").join("Smith2020-Bad.pdf").exists());
        assert!(!root.join("2020").join(".Smith2020-Bad.pdf.part").exists(), "scratch removed");
        assert!(src.exists());
        assert!(store.moves().planned().unwrap().is_empty());
        assert_eq!(store.moves().get(1).unwrap().unwrap().phase, "failed");
        // the name is free again
        assert!(!store.moves().claimed_destination(&root.join("2020/Smith2020-Bad.pdf").to_string_lossy()).unwrap());
    }

    #[test]
    fn recovery_completes_a_landed_copy() {
        let (_t, src, root, sha, store) = setup(b"landed");
        // Simulate a crash after the rename but before the commit.
        let dest = root.join("2020").join("Smith2020-Landed.pdf");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(&src, &dest).unwrap();
        store
            .moves()
            .plan(MoveKind::Copy, &sha, &src.to_string_lossy(), &dest.to_string_lossy())
            .unwrap();
        let r = recover_planned_copies(&store).unwrap();
        assert_eq!(r, Recovery { completed: 1, rolled_back: 0 });
        assert!(store.icloud().has_managed_copy(&sha).unwrap());
        assert!(store.moves().planned().unwrap().is_empty());
        assert!(dest.exists() && src.exists());
    }

    #[test]
    fn recovery_rolls_back_a_half_written_copy() {
        let (_t, src, root, sha, store) = setup(b"whole file");
        let dest = root.join("2020").join("Smith2020-Half.pdf");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(scratch_path(&dest), b"whole").unwrap(); // truncated scratch
        store
            .moves()
            .plan(MoveKind::Copy, &sha, &src.to_string_lossy(), &dest.to_string_lossy())
            .unwrap();
        let r = recover_planned_copies(&store).unwrap();
        assert_eq!(r, Recovery { completed: 0, rolled_back: 1 });
        assert!(!scratch_path(&dest).exists());
        assert!(!dest.exists());
        assert!(src.exists(), "the original is never touched");
        assert!(!store.icloud().has_managed_copy(&sha).unwrap());
        assert!(store.moves().planned().unwrap().is_empty());
    }

    #[test]
    fn recovery_does_not_touch_a_foreign_file_at_the_destination() {
        let (_t, src, root, sha, store) = setup(b"mine");
        let dest = root.join("2020").join("Smith2020-Clash.pdf");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"not mine").unwrap();
        store
            .moves()
            .plan(MoveKind::Copy, &sha, &src.to_string_lossy(), &dest.to_string_lossy())
            .unwrap();
        let r = recover_planned_copies(&store).unwrap();
        assert_eq!(r.rolled_back, 1);
        assert_eq!(fs::read(&dest).unwrap(), b"not mine");
    }
}
