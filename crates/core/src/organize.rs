//! The Downloads organizer (DESIGN §6.7), confirm mode: a plan first, nothing moves until the
//! user picks items and confirms; every move can be undone.
//!
//! What the plan proposes for each PDF directly in `~/Downloads` (subfolders are left alone):
//! * a recognised work the library folder does not hold yet: **move it into the library**,
//!   under the library name (`{year}/{Author}{year}-{title}.pdf`);
//! * a recognised work whose exact bytes are already in the library folder: **move this copy
//!   to the Trash** (offered unticked; the Trash, not a delete, and undoable);
//! * anything not recognised as a work: nothing (counted only);
//! * a file changed in the last [`SETTLE_SECS`] seconds: nothing yet (it may still be downloading).
//!
//! Subfolders (`Downloads/论文集/…`) are the user's own grouping: each top-level subfolder is
//! asked about once — organize its papers one by one (`each`, then they are treated like the
//! files above, at any depth) or leave it alone (`ignore`) — and the answer is remembered.
//!
//! "Recognised" is whatever the pipeline decided (identifier, record, local judge, LLM); this
//! module makes no judgement of its own.

use crate::filing::{NameParts, library_name, move_into_library, trash_file, undo};
use crate::library::{Library, WorkSummary};
use crate::{Error, Result, downloads_dir, now_ms};
use serde::Serialize;
use std::path::{MAIN_SEPARATOR, Path};

/// A file must be unchanged this long before it is offered (downloads in progress).
pub const SETTLE_SECS: i64 = 30;
/// How far back the "recently organized" list (with undo) reaches.
pub const RECENT_DAYS: i64 = 30;
/// Settings key: `{ "<subfolder path>": "each" | "ignore" }`.
const K_SUBFOLDERS: &str = "organize.subfolders";

/// What to do with the papers in a subfolder of Downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderChoice {
    /// Organize them one by one, like files directly in Downloads.
    Each,
    /// Leave the folder alone.
    Ignore,
}

/// A subfolder of Downloads holding recognised papers, and what was decided about it.
#[derive(Debug, Clone, Serialize)]
pub struct OrganizeFolder {
    pub path: String,
    pub name: String,
    /// `None`: not decided yet (its papers are not in the plan until it is).
    pub choice: Option<FolderChoice>,
    /// Recognised works in it (at any depth) that the library does not hold yet.
    pub papers: usize,
    /// All PDFs in it.
    pub pdfs: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrganizeAction {
    /// Into the library folder.
    Move,
    /// The library already has these bytes: this copy can go to the Trash.
    Trash,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizeItem {
    pub path: String,
    pub file_name: String,
    pub size: i64,
    pub work: WorkSummary,
    pub action: OrganizeAction,
    /// `Move`: where it would go (a `-2` suffix is added if the name is taken by then).
    pub to_path: Option<String>,
    /// `Trash`: the copy already in the library.
    pub library_copy: Option<String>,
    /// The work's record was checked against this PDF (auto mode only moves these).
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizePlan {
    pub folder: String,
    /// `None`: no library folder chosen yet; nothing can be moved.
    pub library_root: Option<String>,
    pub items: Vec<OrganizeItem>,
    /// PDFs in the folder not recognised as papers or books (left alone).
    pub unrecognized: usize,
    /// Changed in the last `SETTLE_SECS` seconds, or not hashed yet (left for the next look).
    pub settling: usize,
    /// Subfolders with recognised papers, undecided ones first.
    pub folders: Vec<OrganizeFolder>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizedMove {
    pub move_id: i64,
    /// `move` | `trash`
    pub kind: String,
    pub from_path: String,
    pub to_path: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizeFailure {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OrganizeResult {
    pub done: Vec<OrganizedMove>,
    pub failed: Vec<OrganizeFailure>,
}

fn file_stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Library {
    fn name_parts(&self, work_id: i64, path: &Path) -> Result<NameParts> {
        let m = self.store.icloud().naming_meta(work_id)?.unwrap_or_default();
        Ok(NameParts { title: m.title, year: m.year, first_author_family: m.first_author_family, fallback_stem: file_stem(path) })
    }

    fn folder_choices(&self) -> Result<std::collections::BTreeMap<String, FolderChoice>> {
        Ok(self.store.settings().get(K_SUBFOLDERS)?.unwrap_or_default())
    }

    /// Remember what to do with a subfolder of Downloads (`None`: ask again).
    pub fn organize_set_folder(&self, path: &str, choice: Option<FolderChoice>) -> Result<()> {
        let mut m = self.folder_choices()?;
        match choice {
            Some(c) => m.insert(path.trim_end_matches(MAIN_SEPARATOR).to_string(), c),
            None => m.remove(path.trim_end_matches(MAIN_SEPARATOR)),
        };
        Ok(self.store.settings().set(K_SUBFOLDERS, &m)?)
    }

    /// The plan for `folder` (default `~/Downloads`). Reads the database and file times only.
    pub fn organize_plan_in(&self, folder: &Path) -> Result<OrganizePlan> {
        self.plan_in(folder, SETTLE_SECS)
    }

    /// The plan, counting files changed in the last `settle_secs` as still being written.
    pub(crate) fn plan_in(&self, folder: &Path, settle_secs: i64) -> Result<OrganizePlan> {
        let root = self.store.library().library_root()?;
        let prefix = format!("{}{MAIN_SEPARATOR}", folder.to_string_lossy().trim_end_matches(MAIN_SEPARATOR));
        let mut plan = OrganizePlan {
            folder: folder.to_string_lossy().into_owned(),
            library_root: root.as_ref().map(|r| r.to_string_lossy().into_owned()),
            items: Vec::new(),
            unrecognized: 0,
            settling: 0,
            folders: Vec::new(),
        };
        let choices = self.folder_choices()?;
        let mut folders: std::collections::BTreeMap<String, OrganizeFolder> = std::collections::BTreeMap::new();
        let now_s = now_ms() / 1000;
        let rows = self.store.moves().watched_files(&prefix)?;
        let work_ids: Vec<i64> = rows.iter().filter_map(|r| r.work_id).collect();
        let summaries: std::collections::HashMap<i64, WorkSummary> =
            self.store.works().summaries(&work_ids)?.into_iter().map(|w| (w.id, w.into())).collect();
        for r in rows {
            // In a subfolder: only once the user said to organize it one by one.
            if let Some((sub, _)) = r.path[prefix.len()..].split_once(MAIN_SEPARATOR) {
                let sub_path = format!("{prefix}{sub}");
                let choice = choices.get(&sub_path).copied();
                let f = folders.entry(sub_path.clone()).or_insert_with(|| OrganizeFolder {
                    path: sub_path.clone(),
                    name: sub.to_string(),
                    choice,
                    papers: 0,
                    pdfs: 0,
                });
                f.pdfs += 1;
                if r.work_id.is_some() && r.library_copy.is_none() {
                    f.papers += 1;
                }
                if choice != Some(FolderChoice::Each) {
                    continue;
                }
            }
            let p = Path::new(&r.path);
            let Ok(meta) = std::fs::metadata(p) else { continue };
            let mtime_s = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
            if r.sha256.is_none() || now_s - mtime_s < settle_secs || meta.len() as i64 != r.size {
                plan.settling += 1;
                continue;
            }
            let Some(work_id) = r.work_id else {
                plan.unrecognized += 1;
                continue;
            };
            let Some(work) = summaries.get(&work_id).cloned() else {
                plan.unrecognized += 1;
                continue;
            };
            let (action, to_path) = match &r.library_copy {
                Some(_) => (OrganizeAction::Trash, None),
                None => {
                    let to = root.as_ref().map(|root| {
                        let (dir, stem) = library_name(&self.name_parts(work_id, p).unwrap_or_default());
                        root.join(dir).join(format!("{stem}.pdf")).to_string_lossy().into_owned()
                    });
                    (OrganizeAction::Move, to)
                }
            };
            plan.items.push(OrganizeItem {
                file_name: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                path: r.path,
                size: r.size,
                work,
                action,
                to_path,
                library_copy: r.library_copy,
                verified: r.verified,
            });
        }
        // Folders worth asking about: ones with papers to file, or already decided.
        let mut folders: Vec<OrganizeFolder> = folders.into_values().filter(|f| f.papers > 0 || f.choice.is_some()).collect();
        folders.sort_by_key(|f| (f.choice.is_some(), f.name.clone()));
        plan.folders = folders;
        Ok(plan)
    }

    /// The periodic check (DESIGN §6.7.1): unless the organizer is off or a scan is running,
    /// scan `~/Downloads` only and run the stages on what is new there; in auto mode the
    /// pipeline then moves the verified works into the library. `None` when skipped.
    pub async fn check_downloads(&self, on_changed: impl Fn() + Send + Sync + 'static) -> Result<Option<crate::Report>> {
        if self.store.library().inbox_mode()? == paperca_store::InboxMode::Off || self.is_running() {
            return Ok(None);
        }
        let dir = downloads_dir();
        if !dir.is_dir() {
            return Ok(None);
        }
        let opts = crate::RunOptions { scan_roots: vec![dir], downloads_check: true, ..Default::default() };
        match self.run_pipeline(opts, |_| {}, on_changed).await {
            Ok(r) => Ok(Some(r)),
            // A scan started in between: that one covers Downloads too.
            Err(_) if self.is_running() => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn organize_plan(&self) -> Result<OrganizePlan> {
        self.organize_plan_in(&downloads_dir())
    }

    /// Carry out the plan's items for `paths` (each as the current plan says), in `folder`.
    /// A path that is no longer in the plan is reported as failed, untouched.
    pub fn organize_apply_in(&self, folder: &Path, paths: &[String]) -> Result<OrganizeResult> {
        self.apply_in(folder, paths, SETTLE_SECS)
    }

    pub(crate) fn apply_in(&self, folder: &Path, paths: &[String], settle_secs: i64) -> Result<OrganizeResult> {
        let plan = self.plan_in(folder, settle_secs)?;
        let mut out = OrganizeResult::default();
        for path in paths {
            let Some(item) = plan.items.iter().find(|i| &i.path == path) else {
                out.failed.push(OrganizeFailure { path: path.clone(), error: "不在整理计划里了（文件变了或已经处理过）".into() });
                continue;
            };
            let p = Path::new(&item.path);
            let sha = self.store.files().by_path(&item.path)?.and_then(|f| f.blob_sha);
            let Some(sha) = sha else {
                out.failed.push(OrganizeFailure { path: path.clone(), error: "还没算过指纹".into() });
                continue;
            };
            let res = match item.action {
                OrganizeAction::Move => match &plan.library_root {
                    Some(root) => self
                        .name_parts(item.work.id, p)
                        .and_then(|parts| move_into_library(&self.store, Path::new(root), p, &sha, &parts))
                        .map(|m| m.move_id),
                    None => Err(Error::Msg("还没有选论文库目录".into())),
                },
                OrganizeAction::Trash => trash_file(&self.store, p, &sha),
            };
            match res {
                Ok(id) => {
                    if let Some(row) = self.store.moves().get(id)? {
                        out.done.push(OrganizedMove { move_id: id, kind: row.kind, from_path: row.from_path, to_path: row.to_path, at: row.at });
                    }
                    // The work's files changed (path, count): reindex it.
                    self.store.pipeline().mark_works_dirty(&[item.work.id])?;
                }
                Err(e) => out.failed.push(OrganizeFailure { path: path.clone(), error: e.to_string() }),
            }
        }
        Ok(out)
    }

    pub fn organize_apply(&self, paths: &[String]) -> Result<OrganizeResult> {
        self.organize_apply_in(&downloads_dir(), paths)
    }

    /// Put an organized file back where it was. Returns its path.
    pub fn organize_undo(&self, move_id: i64) -> Result<String> {
        let row = self.store.moves().get(move_id)?.ok_or_else(|| Error::Msg(format!("no move {move_id}")))?;
        let back = undo(&self.store, &row)?;
        Ok(back.to_string_lossy().into_owned())
    }

    /// Moves and trashes of the last `RECENT_DAYS` days that were not undone, newest first.
    pub fn organize_recent(&self) -> Result<Vec<OrganizedMove>> {
        let since = now_ms() - RECENT_DAYS * 86_400_000;
        Ok(self
            .store
            .moves()
            .recent_moves(since)?
            .into_iter()
            .map(|r| OrganizedMove { move_id: r.id, kind: r.kind, from_path: r.from_path, to_path: r.to_path, at: r.at })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paperca_store::{FileRole, FoundFileRow, Store, WorkMeta};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    /// A file in `dl`, settled (an hour old), hashed, recorded; linked to a new work if `title`.
    fn add(s: &Store, dl: &Path, name: &str, body: &[u8], title: Option<&str>) -> PathBuf {
        // `name` may hold a subfolder: `sub/other.pdf`.
        let p = name.split('/').fold(dl.to_path_buf(), |p, c| p.join(c));
        fs::write(&p, body).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        let f = paperca_scan::stat_found(&p).unwrap();
        let (id, _) = s
            .files()
            .upsert_found(&FoundFileRow {
                path: p.to_string_lossy().into_owned(),
                size: f.size as i64,
                mtime_ms: f.mtime_ms,
                dev: f.dev as i64,
                inode: f.inode as i64,
                dataless: false,
                where_from: None,
                role: FileRole::Linked,
            })
            .unwrap();
        let sha = paperca_scan::hash_file(&p).unwrap();
        s.files().set_hash(id, &sha).unwrap();
        if let Some(t) = title {
            let w = s.works().upsert_resolved(&WorkMeta { title: Some(t.into()), year: Some(2021), ..Default::default() }, &[]).unwrap();
            s.works().link_blob(&sha, w, None).unwrap();
        }
        p
    }

    #[test]
    fn plan_apply_and_undo_in_a_downloads_folder() {
        let base = std::env::temp_dir().join(format!("paperca-organize-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (dl, root) = (base.join("Downloads"), base.join("Papers"));
        fs::create_dir_all(dl.join("sub")).unwrap();
        let s = Store::open_in_memory().unwrap();
        s.library().set_library_root(&root).unwrap();
        let lib = Library::new(s.clone(), base.join("data"));

        let paper = add(&s, &dl, "1-s2.0-main.pdf", b"%PDF paper", Some("A review of denoising"));
        let _invoice = add(&s, &dl, "invoice.pdf", b"%PDF invoice", None);
        let _nested = add(&s, &dl, "sub/other.pdf", b"%PDF nested", Some("Nested"));
        let fresh = dl.join("downloading.pdf");
        fs::write(&fresh, b"%PDF fresh").unwrap();
        let f = paperca_scan::stat_found(&fresh).unwrap();
        s.files()
            .upsert_found(&FoundFileRow { path: fresh.to_string_lossy().into_owned(), size: f.size as i64, mtime_ms: f.mtime_ms, dev: f.dev as i64, inode: f.inode as i64, dataless: false, where_from: None, role: FileRole::Linked })
            .unwrap();

        let plan = lib.organize_plan_in(&dl).unwrap();
        assert_eq!(plan.items.len(), 1, "{plan:?}");
        assert_eq!((plan.unrecognized, plan.settling), (1, 1));
        // the subfolder is asked about, its paper waits
        assert_eq!(plan.folders.len(), 1);
        assert_eq!((plan.folders[0].name.as_str(), plan.folders[0].choice, plan.folders[0].papers), ("sub", None, 1));
        let sub = plan.folders[0].path.clone();
        lib.organize_set_folder(&sub, Some(FolderChoice::Each)).unwrap();
        assert_eq!(lib.organize_plan_in(&dl).unwrap().items.len(), 2, "one by one: its paper joins the plan");
        lib.organize_set_folder(&sub, Some(FolderChoice::Ignore)).unwrap();
        let p = lib.organize_plan_in(&dl).unwrap();
        assert_eq!((p.items.len(), p.folders[0].choice), (1, Some(FolderChoice::Ignore)));
        lib.organize_set_folder(&sub, None).unwrap();
        let item = &plan.items[0];
        assert_eq!(item.action, OrganizeAction::Move);
        assert!(Path::new(item.to_path.as_deref().unwrap()).ends_with("2021/2021-A-review-of-denoising.pdf"), "{:?}", item.to_path);

        let res = lib.organize_apply_in(&dl, &[item.path.clone(), "/nope.pdf".into()]).unwrap();
        assert_eq!((res.done.len(), res.failed.len()), (1, 1));
        let moved = PathBuf::from(&res.done[0].to_path);
        assert!(moved.exists() && !paper.exists());
        // Now in the library: nothing left to propose, and it is in the recent list.
        assert!(lib.organize_plan_in(&dl).unwrap().items.is_empty());
        assert_eq!(lib.organize_recent().unwrap().len(), 1);

        assert_eq!(lib.organize_undo(res.done[0].move_id).unwrap(), paper.to_string_lossy());
        assert!(paper.exists() && !moved.exists());
        assert_eq!(lib.organize_plan_in(&dl).unwrap().items.len(), 1, "offered again");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_copy_the_library_already_holds_is_offered_for_the_trash() {
        let base = std::env::temp_dir().join(format!("paperca-organize-dup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (dl, root) = (base.join("Downloads"), base.join("Papers"));
        fs::create_dir_all(&dl).unwrap();
        let s = Store::open_in_memory().unwrap();
        s.library().set_library_root(&root).unwrap();
        let lib = Library::new(s.clone(), base.join("data"));
        let p = add(&s, &dl, "a.pdf", b"%PDF same", Some("Same"));
        // the same bytes as a library file
        let sha = s.files().by_path(&p.to_string_lossy()).unwrap().unwrap().blob_sha.unwrap();
        let copy = root.join("2021/x.pdf");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(&copy, b"%PDF same").unwrap();
        let f = paperca_scan::stat_found(&copy).unwrap();
        let (id, _) = s
            .files()
            .upsert_found(&FoundFileRow { path: copy.to_string_lossy().into_owned(), size: f.size as i64, mtime_ms: f.mtime_ms, dev: f.dev as i64, inode: f.inode as i64, dataless: false, where_from: None, role: FileRole::Managed })
            .unwrap();
        s.files().set_hash(id, &sha).unwrap();
        let plan = lib.organize_plan_in(&dl).unwrap();
        assert_eq!(plan.items[0].action, OrganizeAction::Trash);
        assert_eq!(plan.items[0].library_copy.as_deref(), Some(&*copy.to_string_lossy()));
        let _ = fs::remove_dir_all(&base);
    }
}
