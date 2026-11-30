//! The page open in the app's browser, for the assistant: online PDFs and pages are kept in a
//! temporary area (`<data>/web-cache/`, not the library) as the user views them, and the page
//! in front is recorded in `current.json`. The assistant reads it with its `read_web_page`
//! tool. Nothing here is imported; 加入论文库 does that.

use crate::library::Library;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Plain pages are split into chunks of about this many characters, read like PDF pages.
const CHUNK_CHARS: usize = 4000;

/// A page as the browser recorded it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WebPage {
    pub url: String,
    pub title: String,
    /// The PDF shown, saved in the temporary area.
    pub pdf: Option<PathBuf>,
    /// The visible text of an ordinary page.
    pub text: Option<PathBuf>,
}

/// The cache keeps at most this many bytes ...
pub const WEB_CACHE_MAX_BYTES: u64 = 500 * 1024 * 1024;
/// ... and nothing unused for longer than this.
pub const WEB_CACHE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// The limits are checked again after this many bytes were written since the last check.
pub const WEB_CACHE_CHECK_EVERY: u64 = 50 * 1024 * 1024;

/// Bytes written to the cache since the last check.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// What a pass over the cache removed.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq)]
pub struct Evicted {
    pub entries: usize,
    pub bytes: u64,
}

pub fn web_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("web-cache")
}

/// Size of a file or of everything under a directory, and the newest modification time in it
/// (a file's time is its last use: putting a page in front touches it, see `touch`).
fn measure(path: &Path) -> (u64, SystemTime) {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return (0, SystemTime::UNIX_EPOCH) };
    let own = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if !meta.is_dir() {
        return (meta.len(), own);
    }
    let (mut bytes, mut newest) = (0, own);
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let (b, t) = measure(&e.path());
            bytes += b;
            newest = newest.max(t);
        }
    }
    (bytes, newest)
}

/// Total size of a file or of everything under a directory.
pub(crate) fn path_size(path: &Path) -> u64 {
    measure(path).0
}

/// Mark a cached file as used now.
fn touch(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Bring `dir` within `max_bytes` and `max_age`, removing entries (files, or directories with
/// their contents) used longest ago first: everything older than `max_age`, then the oldest
/// until the total fits. `protected` entries (by top-level name) are never removed.
fn evict(dir: &Path, now: SystemTime, max_bytes: u64, max_age: Duration, protected: &HashSet<String>) -> Evicted {
    let Ok(rd) = std::fs::read_dir(dir) else { return Evicted::default() };
    let mut entries: Vec<(PathBuf, u64, SystemTime, bool)> = rd
        .flatten()
        .map(|e| {
            let (bytes, used) = measure(&e.path());
            let keep = protected.contains(&e.file_name().to_string_lossy().into_owned());
            (e.path(), bytes, used, keep)
        })
        .collect();
    entries.sort_by_key(|e| e.2);
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    let mut out = Evicted::default();
    for (path, bytes, used, keep) in entries {
        let stale = now.duration_since(used).is_ok_and(|age| age > max_age);
        if keep || !(stale || total > max_bytes) {
            continue;
        }
        let gone = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        if gone.is_ok() {
            total = total.saturating_sub(bytes);
            out.entries += 1;
            out.bytes += bytes;
        }
    }
    out
}

/// Text split at paragraph ends into numbered chunks.
fn chunks(text: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    let mut cur = String::new();
    for para in text.split('\n') {
        if cur.chars().count() + para.chars().count() > CHUNK_CHARS && !cur.is_empty() {
            out.push((out.len() as u32 + 1, std::mem::take(&mut cur)));
        }
        cur.push_str(para);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        out.push((out.len() as u32 + 1, cur));
    }
    out
}

impl Library {
    /// Enforce the cache limits ([`WEB_CACHE_MAX_BYTES`], [`WEB_CACHE_MAX_AGE`]) now. The page
    /// in front (`current.json` and the files it names) is never removed. Called at start-up.
    pub fn sweep_web_cache(&self) -> Evicted {
        let dir = web_cache_dir(self.data_dir());
        let mut protected: HashSet<String> = HashSet::from(["current.json".to_string()]);
        if let Some(page) = std::fs::read(dir.join("current.json")).ok().and_then(|r| serde_json::from_slice::<WebPage>(&r).ok()) {
            for f in [page.pdf, page.text].into_iter().flatten() {
                if let Some(n) = f.file_name() {
                    protected.insert(n.to_string_lossy().into_owned());
                }
            }
        }
        WRITTEN.store(0, Ordering::Relaxed);
        evict(&dir, SystemTime::now(), WEB_CACHE_MAX_BYTES, WEB_CACHE_MAX_AGE, &protected)
    }

    /// Say that `bytes` were just written to the cache. Every [`WEB_CACHE_CHECK_EVERY`] bytes
    /// the limits are checked again (in the background).
    pub fn note_web_cache_write(&self, bytes: u64) {
        if WRITTEN.fetch_add(bytes, Ordering::Relaxed) + bytes >= WEB_CACHE_CHECK_EVERY {
            let lib = self.clone();
            std::thread::spawn(move || {
                lib.sweep_web_cache();
            });
        }
    }

    /// Empty the cache, the page in front included (it is kept again when it next loads).
    /// Returns what was removed.
    pub fn clear_web_cache(&self) -> Result<Evicted> {
        let dir = web_cache_dir(self.data_dir());
        let bytes = path_size(&dir);
        let entries = std::fs::read_dir(&dir).map(|rd| rd.flatten().count()).unwrap_or(0);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Msg(format!("web cache: {e}"))),
        }
        WRITTEN.store(0, Ordering::Relaxed);
        Ok(Evicted { entries, bytes })
    }

    /// Record the page in front of the browser (`None`: no web page in front).
    pub fn set_current_web_page(&self, page: Option<&WebPage>) -> Result<()> {
        let dir = web_cache_dir(self.data_dir());
        let io = |e: std::io::Error| Error::Msg(format!("web cache: {e}"));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let path = dir.join("current.json");
        match page {
            // In front means in use: its files are the last to go.
            Some(p) => {
                for f in [&p.pdf, &p.text].into_iter().flatten() {
                    touch(f);
                }
                std::fs::write(&path, serde_json::to_vec(p).map_err(|e| Error::Msg(e.to_string()))?).map_err(io)?
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        Ok(())
    }

    /// The page in front of the browser and its text by page (a PDF's pages, or chunks of an
    /// ordinary page). `None` when no web page is in front or nothing of it was kept yet.
    pub fn current_web_page(&self) -> Result<Option<(WebPage, Vec<(u32, String)>)>> {
        let dir = web_cache_dir(self.data_dir());
        let Ok(raw) = std::fs::read(dir.join("current.json")) else { return Ok(None) };
        let Ok(page) = serde_json::from_slice::<WebPage>(&raw) else { return Ok(None) };
        let pages = if let Some(pdf) = page.pdf.as_ref().filter(|p| p.is_file()) {
            let key = format!("pdf-{}", pdf.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            match crate::pipeline::cached_pages(&dir, &key) {
                Some(p) => p,
                None => crate::pipeline::extract_and_cache(&dir, &key, pdf).map_err(Error::Msg)?,
            }
        } else if let Some(t) = page.text.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            chunks(&t)
        } else {
            return Ok(Some((page, Vec::new())));
        };
        Ok(Some((page, pages)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_paragraphs_and_number_from_one() {
        let para = "x".repeat(1500);
        let text = format!("{para}\n{para}\n{para}\n{para}");
        let c = chunks(&text);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].0, 1);
        assert!(c.iter().all(|(_, t)| t.chars().count() <= CHUNK_CHARS + 2));
        assert!(chunks("  \n").is_empty());
    }

    const DAY: Duration = Duration::from_secs(24 * 3600);

    /// A cache file of `len` bytes last used `days_ago` days before `now`.
    fn put(dir: &Path, name: &str, len: usize, now: SystemTime, days_ago: u32) {
        let p = dir.join(name);
        std::fs::write(&p, vec![0u8; len]).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(now - DAY * days_ago).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn nothing_is_removed_within_both_limits() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        put(d.path(), "a.pdf", 400, now, 1);
        put(d.path(), "b.txt", 400, now, 29);
        let r = evict(d.path(), now, 1000, 30 * DAY, &HashSet::new());
        assert_eq!(r, Evicted::default());
        assert_eq!(names(d.path()), ["a.pdf", "b.txt"]);
    }

    #[test]
    fn over_size_removes_least_recently_used_first_until_it_fits() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        put(d.path(), "old.pdf", 400, now, 5);
        put(d.path(), "mid.pdf", 400, now, 3);
        put(d.path(), "new.pdf", 400, now, 1);
        let r = evict(d.path(), now, 900, 30 * DAY, &HashSet::new());
        assert_eq!(r, Evicted { entries: 1, bytes: 400 });
        assert_eq!(names(d.path()), ["mid.pdf", "new.pdf"]);
        let r = evict(d.path(), now, 500, 30 * DAY, &HashSet::new());
        assert_eq!(r.entries, 1);
        assert_eq!(names(d.path()), ["new.pdf"]);
    }

    #[test]
    fn over_age_is_removed_even_when_small() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        put(d.path(), "stale.txt", 10, now, 31);
        put(d.path(), "fresh.txt", 10, now, 2);
        let r = evict(d.path(), now, 1_000_000, 30 * DAY, &HashSet::new());
        assert_eq!(r.entries, 1);
        assert_eq!(names(d.path()), ["fresh.txt"]);
    }

    #[test]
    fn a_directory_counts_whole_and_is_as_recent_as_its_newest_file() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let sub = d.path().join("pdf-x");
        std::fs::create_dir(&sub).unwrap();
        put(&sub, "pages.jsonl", 600, now, 40);
        put(&sub, "more", 600, now, 1);
        put(d.path(), "other.pdf", 100, now, 10);
        // The newest file inside is a day old, so the directory is not stale; the total is
        // over the limit, and the older entry goes first.
        let r = evict(d.path(), now, 1250, 30 * DAY, &HashSet::new());
        assert_eq!(r, Evicted { entries: 1, bytes: 100 });
        assert_eq!(names(d.path()), ["pdf-x"]);
        let r = evict(d.path(), now, 1000, 30 * DAY, &HashSet::new());
        assert_eq!(r, Evicted { entries: 1, bytes: 1200 });
        assert!(names(d.path()).is_empty());
    }

    #[test]
    fn the_page_in_front_stays() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        put(d.path(), "front.pdf", 400, now, 90);
        put(d.path(), "other.pdf", 400, now, 1);
        let keep = HashSet::from(["front.pdf".to_string()]);
        evict(d.path(), now, 100, 30 * DAY, &keep);
        assert_eq!(names(d.path()), ["front.pdf"]);
    }
}
