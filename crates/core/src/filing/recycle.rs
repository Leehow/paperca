//! The Windows Recycle Bin. `SHFileOperationW` with undo moves a file to
//! `<drive>\$Recycle.Bin\<user SID>\$R<id>.<ext>` and writes a matching `$I<id>.<ext>` that
//! records the original path; the shell does not say which `$R` it was, so it is found
//! through its `$I`. Knowing it lets undo put the file back like the macOS Trash does.

use std::path::{Path, PathBuf};

/// Recycle `p`; returns where the file is now.
pub fn recycle(p: &Path) -> Result<PathBuf, String> {
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    use windows::core::PCWSTR;
    let abs = std::path::absolute(p).map_err(|e| e.to_string())?;
    // pFrom is a list of NUL-terminated names, ended by one more NUL.
    let mut from: Vec<u16> = abs.as_os_str().to_string_lossy().encode_utf16().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let started = std::time::SystemTime::now();
    // SAFETY: `op` and the name list it points to live for the call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(format!("SHFileOperationW failed ({rc:#x})"));
    }
    if abs.exists() {
        return Err("the file is still there (the volume may have no Recycle Bin)".into());
    }
    find(&abs, started).ok_or_else(|| "recycled, but its place in the Recycle Bin was not found".into())
}

/// Drop the Recycle Bin's record of a file that was taken back out (undo).
pub fn forget(recycled: &Path) {
    if let Some(info) = info_path(recycled) {
        let _ = std::fs::remove_file(info);
    }
}

/// `$R…` → `$I…` next to it.
fn info_path(recycled: &Path) -> Option<PathBuf> {
    let name = recycled.file_name()?.to_str()?;
    let rest = name.strip_prefix("$R")?;
    Some(recycled.with_file_name(format!("$I{rest}")))
}

/// The newest `$R` whose `$I` names `original` and was written after `since`.
fn find(original: &Path, since: std::time::SystemTime) -> Option<PathBuf> {
    let drive = original.components().next()?;
    let bin = PathBuf::from(drive.as_os_str()).join("\\$Recycle.Bin");
    let want = original.as_os_str().to_string_lossy().trim_start_matches(r"\\?\").to_lowercase();
    let since = since - std::time::Duration::from_secs(2);
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    // Only the current user's SID folder is readable.
    for sid in std::fs::read_dir(&bin).ok()?.flatten() {
        let Ok(entries) = std::fs::read_dir(sid.path()) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else { continue };
            let Ok(t) = e.metadata().and_then(|m| m.modified()) else { continue };
            if t < since || best.as_ref().is_some_and(|(b, _)| *b >= t) {
                continue;
            }
            let Some(path) = std::fs::read(e.path()).ok().and_then(|b| original_path(&b)) else { continue };
            let r = e.path().with_file_name(format!("$R{rest}"));
            if path.to_lowercase() == want && r.exists() {
                best = Some((t, r));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The original path in a `$I` record: version 1 has a fixed 260-character field at 24,
/// version 2 a character count at 24 and the name from 28.
fn original_path(b: &[u8]) -> Option<String> {
    let u64_at = |o: usize| b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()));
    let (start, chars) = match u64_at(0)? {
        1 => (24, 260),
        2 => (28, u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize),
        _ => return None,
    };
    let units: Vec<u16> =
        b.get(start..start + chars * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16(&units[..end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_record_versions() {
        let name: Vec<u16> = r"C:\Users\me\Downloads\a.pdf".encode_utf16().chain([0]).collect();
        let mut v2 = 2u64.to_le_bytes().to_vec();
        v2.extend(10u64.to_le_bytes());
        v2.extend(0u64.to_le_bytes());
        v2.extend((name.len() as u32).to_le_bytes());
        v2.extend(name.iter().flat_map(|u| u.to_le_bytes()));
        assert_eq!(original_path(&v2).as_deref(), Some(r"C:\Users\me\Downloads\a.pdf"));
        let mut v1 = 1u64.to_le_bytes().to_vec();
        v1.extend([0u8; 16]);
        let mut field = name.clone();
        field.resize(260, 0);
        v1.extend(field.iter().flat_map(|u| u.to_le_bytes()));
        assert_eq!(original_path(&v1).as_deref(), Some(r"C:\Users\me\Downloads\a.pdf"));
        assert_eq!(info_path(Path::new(r"C:\$Recycle.Bin\S-1\$RAB12.pdf")), Some(PathBuf::from(r"C:\$Recycle.Bin\S-1\$IAB12.pdf")));
    }

    #[test]
    fn recycles_and_finds_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("recycle-me.pdf");
        std::fs::write(&f, b"%PDF-1.4 bin").unwrap();
        let at = recycle(&f).unwrap();
        assert!(!f.exists());
        assert_eq!(std::fs::read(&at).unwrap(), b"%PDF-1.4 bin");
        std::fs::rename(&at, &f).unwrap();
        forget(&at);
        assert!(f.exists());
    }
}
