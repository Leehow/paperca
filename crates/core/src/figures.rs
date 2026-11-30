//! Paper pictures kept to recognise a paper by (DESIGN §7.5, docs/SPACE.md §3).
//!
//! `<data>/figures/<blob sha>/` holds up to a handful of thumbnails cut from a paper the user
//! has opened: `<n>.jpg` (long side 640 px, the detail view) and `<n>.s.jpg` (320 px, the
//! list rows), and `index.json` written last. The index is the "done" mark, also for a paper
//! with no picture that qualifies, so opening a paper again costs nothing; a changed
//! [`VERSION`] (new rules) redoes it. Nothing here expires: the pictures stay with the paper.
//! Only an orphan, a directory whose blob the library has no record of any more, is removed.

use crate::library::Library;
use crate::webpage::path_size;
use crate::{Error, Result};
use paperca_pdf::figures::Figure;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Bump when the extraction rules change, so the pictures are made again on the next open.
pub const VERSION: u32 = 1;

/// One stored picture. `w`, `h` are the large file's size, `sw`, `sh` the small one's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureMeta {
    pub n: u32,
    pub page: u32,
    pub w: u32,
    pub h: u32,
    pub sw: u32,
    pub sh: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureIndex {
    pub version: u32,
    pub figures: Vec<FigureMeta>,
}

/// The pictures of one work, from the file of it that was opened.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkFigures {
    pub work_id: i64,
    pub sha256: String,
    pub figures: Vec<FigureMeta>,
}

/// What [`ensure`] did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ensured {
    /// Already done for this version.
    Cached(usize),
    /// Extracted now, this many pictures (possibly none).
    Made(usize),
}

fn io(e: std::io::Error) -> Error {
    Error::Msg(e.to_string())
}

pub fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn read_index(root: &Path, sha: &str) -> Option<FigureIndex> {
    if !is_sha(sha) {
        return None;
    }
    let idx: FigureIndex = serde_json::from_slice(&std::fs::read(root.join(sha).join("index.json")).ok()?).ok()?;
    (idx.version == VERSION).then_some(idx)
}

fn file_name(n: u32, small: bool) -> String {
    if small { format!("{n}.s.jpg") } else { format!("{n}.jpg") }
}

/// Make sure the pictures of blob `sha` are stored. `extract` is called only when they are
/// not (or were made by older rules); it gets the PDF's path. Written into a scratch
/// directory and moved into place, so a crash leaves nothing half done.
pub fn ensure(root: &Path, sha: &str, pdf: &Path, extract: impl FnOnce(&Path) -> Result<Vec<Figure>>) -> Result<Ensured> {
    if !is_sha(sha) {
        return Err(Error::Msg("bad blob hash".into()));
    }
    if let Some(idx) = read_index(root, sha) {
        return Ok(Ensured::Cached(idx.figures.len()));
    }
    let figs = extract(pdf)?;
    std::fs::create_dir_all(root).map_err(io)?;
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = root.join(format!("{sha}.tmp-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(io)?;
    let done = (|| -> Result<()> {
        let mut metas = Vec::new();
        for (i, f) in figs.iter().enumerate() {
            let n = i as u32 + 1;
            std::fs::write(tmp.join(file_name(n, false)), &f.large).map_err(io)?;
            std::fs::write(tmp.join(file_name(n, true)), &f.small).map_err(io)?;
            metas.push(FigureMeta { n, page: f.page, w: f.width, h: f.height, sw: f.small_width, sh: f.small_height });
        }
        let idx = FigureIndex { version: VERSION, figures: metas };
        std::fs::write(tmp.join("index.json"), serde_json::to_vec(&idx).map_err(|e| Error::Msg(e.to_string()))?).map_err(io)?;
        let dir = root.join(sha);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(io)?;
        }
        std::fs::rename(&tmp, &dir).map_err(io)?;
        Ok(())
    })();
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    done?;
    Ok(Ensured::Made(figs.len()))
}

/// The file of picture `n` of blob `sha`, if stored.
pub fn image_file(root: &Path, sha: &str, n: u32, small: bool) -> Option<PathBuf> {
    let idx = read_index(root, sha)?;
    idx.figures.iter().any(|f| f.n == n).then(|| root.join(sha).join(file_name(n, small)))
}

/// Every blob with at least one stored picture.
pub fn list(root: &Path) -> Vec<(String, FigureIndex)> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let idx = read_index(root, &name)?;
            (!idx.figures.is_empty()).then_some((name, idx))
        })
        .collect()
}

/// Scratch directories older than this are leftovers of a crash.
const STALE_SCRATCH: Duration = Duration::from_secs(3600);

/// Remove the directories of blobs for which `known` says the library has no record, and
/// stale scratch directories. Idempotent. Returns how many directories went.
pub fn prune_orphans(root: &Path, known: impl Fn(&str) -> bool) -> usize {
    let Ok(rd) = std::fs::read_dir(root) else { return 0 };
    let mut removed = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let orphan = if is_sha(&name) {
            !known(&name)
        } else if name.contains(".tmp-") {
            e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_SCRATCH)
        } else {
            false // not ours
        };
        if orphan && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Blobs being extracted right now, and the one-at-a-time lock for the page rendering.
static BUSY: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

impl Library {
    pub fn figures_dir(&self) -> PathBuf {
        self.data_dir().join("figures")
    }

    /// Store the pictures of blob `sha` (blocking: renders pages). A file that is not at hand
    /// is an error and nothing is recorded, so the next open tries again.
    pub fn extract_figures(&self, sha: &str) -> Result<Ensured> {
        let sha = sha.to_ascii_lowercase();
        let root = self.figures_dir();
        if let Some(idx) = read_index(&root, &sha) {
            return Ok(Ensured::Cached(idx.figures.len()));
        }
        let path = self.blob_path(&sha)?.ok_or_else(|| Error::Msg("no readable file for this hash".into()))?;
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        ensure(&root, &sha, Path::new(&path), |p| {
            paperca_pdf::figures::extract(p, &paperca_pdf::figures::Options::default()).map_err(|e| Error::Msg(e.to_string()))
        })
    }

    /// [`Self::extract_figures`] on a background thread, skipped when this blob is already
    /// being done. `done` is told the hash when pictures were newly stored.
    pub fn extract_figures_in_background(&self, sha: &str, done: impl FnOnce(&str) + Send + 'static) {
        let sha = sha.to_ascii_lowercase();
        if !is_sha(&sha) || read_index(&self.figures_dir(), &sha).is_some() {
            return;
        }
        if !BUSY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(sha.clone()) {
            return;
        }
        let lib = self.clone();
        let spawned = std::thread::Builder::new().name("figures".into()).spawn(move || {
            let r = lib.extract_figures(&sha);
            BUSY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).remove(&sha);
            match r {
                Ok(Ensured::Made(n)) if n > 0 => done(&sha),
                Ok(_) => {}
                Err(e) => tracing::debug!("figures of {sha}: {e}"),
            }
        });
        if spawned.is_err() {
            // could not start: forget the claim so a later open can try
            BUSY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).clear();
        }
    }

    /// For every work with stored pictures, the pictures of the file of it that has them
    /// (the primary file first).
    pub fn figure_overview(&self) -> Result<Vec<WorkFigures>> {
        let root = self.figures_dir();
        let have: HashMap<String, FigureIndex> = list(&root).into_iter().collect();
        if have.is_empty() {
            return Ok(Vec::new());
        }
        let mut best: HashMap<i64, (bool, String)> = HashMap::new();
        for (sha, work, primary) in self.store().works().blob_work_links()? {
            if !have.contains_key(&sha) {
                continue;
            }
            let better = best.get(&work).is_none_or(|(p, s)| (primary, std::cmp::Reverse(&sha)) > (*p, std::cmp::Reverse(s)));
            if better {
                best.insert(work, (primary, sha));
            }
        }
        let mut out: Vec<WorkFigures> = best
            .into_iter()
            .map(|(work_id, (_, sha))| {
                let figures = have[&sha].figures.clone();
                WorkFigures { work_id, sha256: sha, figures }
            })
            .collect();
        out.sort_by_key(|w| w.work_id);
        Ok(out)
    }

    /// A stored picture's JPEG bytes.
    pub fn figure_bytes(&self, sha: &str, n: u32, small: bool) -> Result<Vec<u8>> {
        let file = image_file(&self.figures_dir(), &sha.to_ascii_lowercase(), n, small).ok_or_else(|| Error::Msg("no such picture".into()))?;
        std::fs::read(file).map_err(io)
    }

    /// Remove the pictures of blobs the library has no record of (see [`prune_orphans`]). A
    /// file that is merely offline still has its records, so its pictures stay.
    pub fn prune_figures(&self) -> Result<usize> {
        let root = self.figures_dir();
        if !root.is_dir() {
            return Ok(0);
        }
        let known = self.store().works().known_blob_shas()?;
        Ok(prune_orphans(&root, |sha| known.contains(sha)))
    }

    /// [`Self::prune_figures`] on a background thread.
    pub fn prune_figures_in_background(&self) {
        let lib = self.clone();
        let _ = std::thread::Builder::new().name("figures-prune".into()).spawn(move || {
            if let Err(e) = lib.prune_figures() {
                tracing::debug!("figure clean-up: {e}");
            }
        });
    }

    /// Disk used by the stored pictures.
    pub fn figures_size(&self) -> u64 {
        path_size(&self.figures_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn sha(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn fig(page: u32) -> Figure {
        Figure { page, width: 640, height: 400, large: vec![0xff, 0xd8, 1, 2], small_width: 320, small_height: 200, small: vec![0xff, 0xd8, 3] }
    }

    #[test]
    fn stores_once_and_serves_the_files() {
        let d = tempfile::tempdir().unwrap();
        let (root, s) = (d.path().join("figures"), sha('a'));
        let calls = Cell::new(0);
        let make = |_: &Path| {
            calls.set(calls.get() + 1);
            Ok(vec![fig(2), fig(4)])
        };
        assert_eq!(ensure(&root, &s, Path::new("x.pdf"), make).unwrap(), Ensured::Made(2));
        // opened again: nothing is extracted
        let again = ensure(&root, &s, Path::new("x.pdf"), |_| -> Result<Vec<Figure>> { panic!("must not run") }).unwrap();
        assert_eq!(again, Ensured::Cached(2));
        assert_eq!(calls.get(), 1);
        assert_eq!(std::fs::read(image_file(&root, &s, 2, true).unwrap()).unwrap(), vec![0xff, 0xd8, 3]);
        assert!(image_file(&root, &s, 3, false).is_none());
        assert!(image_file(&root, "../x", 1, false).is_none());
        let idx = read_index(&root, &s).unwrap();
        assert_eq!(idx.figures.iter().map(|f| f.page).collect::<Vec<_>>(), vec![2, 4]);
        // no scratch directory is left behind
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn a_paper_without_figures_is_remembered_and_a_failure_is_not() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("figures");
        let (none, bad) = (sha('b'), sha('c'));
        assert_eq!(ensure(&root, &none, Path::new("x"), |_| Ok(vec![])).unwrap(), Ensured::Made(0));
        assert_eq!(ensure(&root, &none, Path::new("x"), |_| panic!("again")).unwrap(), Ensured::Cached(0));
        assert!(list(&root).is_empty(), "nothing to show for it");
        assert!(ensure(&root, &bad, Path::new("x"), |_| Err(Error::Msg("offline".into()))).is_err());
        assert!(read_index(&root, &bad).is_none());
        assert_eq!(ensure(&root, &bad, Path::new("x"), |_| Ok(vec![fig(1)])).unwrap(), Ensured::Made(1));
    }

    #[test]
    fn old_rules_are_redone() {
        let d = tempfile::tempdir().unwrap();
        let (root, s) = (d.path().join("figures"), sha('d'));
        ensure(&root, &s, Path::new("x"), |_| Ok(vec![fig(1)])).unwrap();
        let stale = FigureIndex { version: VERSION - 1, figures: vec![] };
        std::fs::write(root.join(&s).join("index.json"), serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(ensure(&root, &s, Path::new("x"), |_| Ok(vec![fig(1), fig(2)])).unwrap(), Ensured::Made(2));
    }

    #[test]
    fn only_orphans_are_pruned_and_pruning_is_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("figures");
        let (kept, gone) = (sha('e'), sha('f'));
        for s in [&kept, &gone] {
            ensure(&root, s, Path::new("x"), |_| Ok(vec![fig(1)])).unwrap();
        }
        std::fs::create_dir_all(root.join("notes")).unwrap(); // not ours
        std::fs::create_dir_all(root.join(format!("{}.tmp-1-1", sha('9')))).unwrap(); // fresh scratch: in use
        let known = |s: &str| s == kept;
        assert_eq!(prune_orphans(&root, known), 1);
        assert!(root.join(&kept).is_dir() && !root.join(&gone).exists());
        assert!(root.join("notes").is_dir());
        assert!(root.join(format!("{}.tmp-1-1", sha('9'))).is_dir());
        assert_eq!(prune_orphans(&root, known), 0);
        assert_eq!(prune_orphans(&d.path().join("missing"), known), 0);
    }
}
