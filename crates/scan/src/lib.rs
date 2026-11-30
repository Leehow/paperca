//! paperca-scan: PDF discovery (Spotlight, walkdir fallback) and hashing
//! (DESIGN §6.1–6.2). No database access; `paperca-store` persists the results.

mod exclude;
mod hash;

pub use exclude::ExcludeRules;
pub use hash::{DEFAULT_HASH_THREADS, hash_file, hash_many};

use anyhow::Result;
use std::collections::HashSet;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

mod platform;
pub use platform::is_dataless;

/// `SF_DATALESS`: file content lives in iCloud only; reading it downloads it.
pub const SF_DATALESS: u32 = 0x4000_0000;

#[derive(Debug, Clone, PartialEq)]
pub struct FoundFile {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ms: i64,
    pub dev: u64,
    pub inode: u64,
    /// iCloud placeholder: never open or read.
    pub dataless: bool,
    /// First http(s) URL from the download-origin xattr.
    pub where_from: Option<String>,
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub files: Vec<FoundFile>,
    /// Candidate files dropped by path rules (Spotlight hits).
    pub excluded_files: usize,
    /// Directories pruned by path rules during walkdir fallback.
    pub pruned_dirs: usize,
    /// Roots that fell back to walkdir.
    pub walked_roots: usize,
}

/// Parse a binary plist array of strings and return the first http(s) URL.
pub fn first_http_url(plist_bytes: &[u8]) -> Option<String> {
    let v = plist::Value::from_reader(std::io::Cursor::new(plist_bytes)).ok()?;
    v.as_array()?
        .iter()
        .filter_map(|x| x.as_string())
        .find(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(str::to_string)
}

/// Stat `path` (no content read; safe on iCloud placeholders) into a [`FoundFile`].
pub fn stat_found(path: &Path) -> Option<FoundFile> {
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    let (dev, inode) = platform::file_id(path, &m);
    Some(FoundFile {
        path: path.to_path_buf(),
        size: m.len(),
        mtime_ms: mtime_ms(&m),
        dev,
        inode,
        dataless: is_dataless(&m),
        where_from: platform::where_from(path),
    })
}

fn mtime_ms(m: &Metadata) -> i64 {
    match m.modified().map(|t| t.duration_since(std::time::UNIX_EPOCH)) {
        Ok(Ok(d)) => d.as_millis() as i64,
        Ok(Err(e)) => -(e.duration().as_millis() as i64),
        Err(_) => 0,
    }
}

fn is_pdf_name(p: &Path) -> bool {
    p.extension()
        .map(|e| e.eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

fn walk(root: &Path, rules: &ExcludeRules, d: &mut Discovery) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut pruned = 0usize;
    let it = WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| {
        if e.depth() > 0 && e.file_type().is_dir() && rules.is_dir_excluded(e.path(), root) {
            pruned += 1;
            return false;
        }
        true
    });
    for e in it.flatten() {
        if e.file_type().is_file() && is_pdf_name(e.path()) {
            out.push(e.into_path());
        }
    }
    d.pruned_dirs += pruned;
    out
}

/// Find PDFs under `roots`: Spotlight first, walkdir if mdfind fails or finds
/// nothing for a root. Paths are deduplicated; excluded paths are dropped.
/// macOS privacy-protected folders under `home` (Desktop, Documents, Downloads)
/// that lie inside one of `roots` and that this process cannot list.
///
/// Listing a protected folder is also what makes macOS ask the user for access
/// the first time, so call this before discovery: Spotlight results for these
/// folders are silently filtered while access is missing.
pub fn blocked_protected_folders(home: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
    ["Desktop", "Documents", "Downloads"]
        .iter()
        .map(|n| home.join(n))
        .filter(|dir| dir.is_dir() && roots.iter().any(|r| dir.starts_with(r) || r.starts_with(dir)))
        .filter(|dir| matches!(std::fs::read_dir(dir), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied))
        .collect()
}

pub fn discover_with_stats(roots: &[PathBuf], rules: &ExcludeRules) -> Result<Discovery> {
    discover_in(roots, rules, true)
}

/// [`discover_with_stats`] without Spotlight: every root is walked. For small folders that must
/// be exact right now (a file downloaded a moment ago is not in Spotlight yet).
pub fn discover_walking(roots: &[PathBuf], rules: &ExcludeRules) -> Result<Discovery> {
    discover_in(roots, rules, false)
}

fn discover_in(roots: &[PathBuf], rules: &ExcludeRules, spotlight: bool) -> Result<Discovery> {
    let mut d = Discovery::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for root in roots {
        let found = if spotlight { platform::indexed_pdfs(root) } else { None };
        let mut candidates = match found {
            Some(v) if !v.is_empty() => {
                let before = v.len();
                let kept: Vec<PathBuf> =
                    v.into_iter().filter(|p| !rules.is_excluded(p, root)).collect();
                d.excluded_files += before - kept.len();
                kept
            }
            _ => {
                d.walked_roots += 1;
                walk(root, rules, &mut d)
            }
        };
        candidates.retain(|p| seen.insert(p.clone()));
        for p in candidates {
            if let Some(f) = stat_found(&p) {
                d.files.push(f);
            }
        }
    }
    Ok(d)
}

/// See [`discover_with_stats`].
pub fn discover(roots: &[PathBuf], rules: &ExcludeRules) -> Result<Vec<FoundFile>> {
    Ok(discover_with_stats(roots, rules)?.files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_from_plist_first_http() {
        let arr = plist::Value::Array(vec![
            plist::Value::String("file:///x".into()),
            plist::Value::String("https://arxiv.org/pdf/1706.03762".into()),
            plist::Value::String("https://arxiv.org/abs/1706.03762".into()),
        ]);
        let mut buf = vec![];
        plist::to_writer_binary(&mut buf, &arr).unwrap();
        assert_eq!(first_http_url(&buf).as_deref(), Some("https://arxiv.org/pdf/1706.03762"));
        assert_eq!(first_http_url(b"garbage"), None);
    }
}
