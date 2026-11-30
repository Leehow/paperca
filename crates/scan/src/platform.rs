//! What a file's metadata says, per platform: its identity (device + inode, or volume +
//! file index), whether its content is only in the cloud, where it was downloaded from, and
//! the system's own index of PDFs (Spotlight on macOS; none elsewhere, so roots are walked).

use std::fs::Metadata;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------ unix

#[cfg(unix)]
pub fn file_id(_path: &Path, m: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

/// iCloud placeholder (`SF_DATALESS`): reading it downloads it.
#[cfg(target_os = "macos")]
pub fn is_dataless(m: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    m.st_flags() & crate::SF_DATALESS != 0
}

/// OneDrive / cloud-files placeholder: its content is fetched on first read
/// (`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, or `RECALL_ON_OPEN` / `OFFLINE`).
#[cfg(windows)]
pub fn is_dataless(m: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn is_dataless(_m: &Metadata) -> bool {
    false
}

/// First http(s) URL from the download-origin xattr, read without opening the file's data.
#[cfg(unix)]
pub fn where_from(path: &Path) -> Option<String> {
    let raw = xattr::get(path, "com.apple.metadata:kMDItemWhereFroms").ok().flatten()?;
    crate::first_http_url(&raw)
}

/// Spotlight's PDFs under `root`; `None` when mdfind cannot run.
#[cfg(target_os = "macos")]
pub fn indexed_pdfs(root: &Path) -> Option<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let out = std::process::Command::new("mdfind")
        .args(["-0", "-onlyin"])
        .arg(root)
        .arg(r#"kMDItemContentType == "com.adobe.pdf""#)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Vec<PathBuf> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(std::ffi::OsStr::from_bytes(s)))
        .collect();
    Some(v)
}

#[cfg(not(target_os = "macos"))]
pub fn indexed_pdfs(_root: &Path) -> Option<Vec<PathBuf>> {
    None
}

// ------------------------------------------------------------------ windows

/// Volume serial number + 64-bit file index (what NTFS has for device + inode). The handle
/// is opened for attributes only, which does not fetch a cloud placeholder's content.
#[cfg(windows)]
pub fn file_id(path: &Path, _m: &Metadata) -> (u64, u64) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        GetFileInformationByHandle,
    };
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(7)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path);
    let Ok(f) = f else { return (0, 0) };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a live handle owned by `f`; `info` is a valid out pointer.
    match unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) } {
        Ok(()) => (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ),
        Err(_) => (0, 0),
    }
}

/// The `Zone.Identifier` stream browsers attach to downloads (`HostUrl=`, `ReferrerUrl=`):
/// the download URL first, the page it came from second.
#[cfg(windows)]
pub fn where_from(path: &Path) -> Option<String> {
    let mut ads = path.as_os_str().to_owned();
    ads.push(":Zone.Identifier");
    let text = std::fs::read_to_string(PathBuf::from(ads)).ok()?;
    zone_url(&text)
}

#[cfg(any(windows, test))]
fn zone_url(text: &str) -> Option<String> {
    let value = |key: &str| {
        text.lines()
            .filter_map(|l| l.trim().split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| v.starts_with("http://") || v.starts_with("https://"))
    };
    value("HostUrl").or_else(|| value("ReferrerUrl"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_identifier_gives_the_download_url() {
        let z = "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://arxiv.org/abs/1706.03762\r\nHostUrl=https://arxiv.org/pdf/1706.03762\r\n";
        assert_eq!(zone_url(z).as_deref(), Some("https://arxiv.org/pdf/1706.03762"));
        assert_eq!(zone_url("[ZoneTransfer]\nZoneId=3\nHostUrl=about:internet\nReferrerUrl=https://x.org/p\n").as_deref(), Some("https://x.org/p"));
        assert_eq!(zone_url("[ZoneTransfer]\nZoneId=3\n"), None);
    }
}
