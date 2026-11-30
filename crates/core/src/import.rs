//! A PDF downloaded in the app's own browser goes straight into the library: it lands in a
//! staging folder of ours, the pipeline reads and identifies it, and a recognised work is
//! moved into the library under its library name (a copy the library already has goes to the
//! Trash). Anything the pipeline cannot place is moved on to ~/Downloads, where the user
//! expects downloads, and said so.

use crate::library::Library;
use crate::organize::OrganizeAction;
use crate::pipeline::Stage;
use crate::{Error, Result, downloads_dir};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long an import waits for a running scan to finish before giving up.
const WAIT_FOR_SCAN: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Imported {
    /// Moved into the library.
    Added { work_id: i64, title: String, path: String },
    /// The library already had it; the download went to the Trash.
    AlreadyThere { work_id: i64, title: String },
    /// Not recognised as a work: left in ~/Downloads.
    NotRecognized { path: String },
}

/// How far an import is, for the browser's status line.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ImportStep {
    /// Another run (a scan, or background work such as embedding) holds the pipeline.
    Waiting,
    /// The pipeline is reading and identifying the file.
    Reading { stage: Stage, done: u64, total: u64 },
    /// Moving it into the library under its library name.
    Filing,
}

/// Where the app's browser saves PDFs before they are imported.
pub fn staging_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("browser-downloads")
}

/// `name` in `dir`, numbered when taken ("x (2).pdf").
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("some free name")
}

impl Library {
    /// The library's work for exactly this file (same bytes), if it has one: a PDF the
    /// browser is showing need not be imported again.
    pub fn known_file(&self, path: &Path) -> Result<Option<(i64, String)>> {
        let sha = paperca_scan::hash_file(path).map_err(|e| Error::Msg(format!("{e:#}")))?;
        let Some(id) = self.store.pipeline().work_id_of(&sha)? else { return Ok(None) };
        let title = self.store.works().get(id)?.and_then(|w| w.meta.title).unwrap_or_default();
        Ok(Some((id, title)))
    }

    /// Import one downloaded file from the staging folder (see the module doc).
    pub async fn import_download(
        &self,
        path: &Path,
        on_step: impl Fn(ImportStep) + Send + Sync + 'static,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Imported> {
        let dir = path.parent().ok_or_else(|| Error::Msg("下载的文件没有所在目录".into()))?.to_path_buf();
        let on_changed = std::sync::Arc::new(on_changed);
        let on_step = std::sync::Arc::new(on_step);
        let deadline = tokio::time::Instant::now() + WAIT_FOR_SCAN;
        loop {
            let (oc, os) = (on_changed.clone(), on_step.clone());
            let opts = crate::RunOptions { scan_roots: vec![dir.clone()], downloads_check: true, ..Default::default() };
            let progress = move |p: crate::Progress| {
                if !matches!(p.stage, Stage::Done | Stage::Error) {
                    os(ImportStep::Reading { stage: p.stage, done: p.done, total: p.total });
                }
            };
            match self.run_pipeline(opts, progress, move || oc()).await {
                Ok(_) => break,
                Err(_) if self.is_running() && tokio::time::Instant::now() < deadline => {
                    on_step(ImportStep::Waiting);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
                Err(e) => return Err(e),
            }
        }
        let key = path.to_string_lossy().into_owned();
        // We know the download is complete: no settling time.
        on_step(ImportStep::Filing);
        let plan = self.plan_in(&dir, 0)?;
        if let Some(item) = plan.items.iter().find(|i| i.path == key) {
            let res = self.apply_in(&dir, std::slice::from_ref(&key), 0)?;
            if let Some(f) = res.failed.first() {
                return Err(Error::Msg(f.error.clone()));
            }
            on_changed();
            let (work_id, title) = (item.work.id, item.work.title.clone());
            return Ok(match item.action {
                OrganizeAction::Move => Imported::Added { work_id, title, path: res.done.first().map(|m| m.to_path.clone()).unwrap_or_default() },
                OrganizeAction::Trash => Imported::AlreadyThere { work_id, title },
            });
        }
        let downloads = downloads_dir();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download.pdf".into());
        let to = free_path(&downloads, &name);
        std::fs::rename(path, &to).or_else(|_| std::fs::copy(path, &to).and_then(|_| std::fs::remove_file(path))).map_err(|e| Error::Msg(format!("没能放到下载文件夹：{e}")))?;
        Ok(Imported::NotRecognized { path: to.to_string_lossy().into_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_names() {
        let dir = std::env::temp_dir().join(format!("paperca-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_path(&dir, "a.pdf"), dir.join("a.pdf"));
        std::fs::write(dir.join("a.pdf"), b"x").unwrap();
        assert_eq!(free_path(&dir, "a.pdf"), dir.join("a (2).pdf"));
        std::fs::write(dir.join("a (2).pdf"), b"x").unwrap();
        assert_eq!(free_path(&dir, "a.pdf"), dir.join("a (3).pdf"));
        assert_eq!(free_path(&dir, "noext"), dir.join("noext"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
