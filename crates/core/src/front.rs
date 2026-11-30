//! Pipeline stage `front` (DESIGN §6.5.2): the front matter of long documents.
//!
//! A book's first two pages are usually a series page and a half-title; its title page and
//! copyright page (ISBN, the book's DOI) come a few pages later. For every inspected document of
//! at least [`FRONT_MIN_PAGES`] pages, the first [`FRONT_PAGES`] pages are read (text layer,
//! OCR where it is missing, through the shared OCR cache) into `parsed/<sha>/front.txt`, and the
//! identifiers found there are added to the blob's. The metadata stage verifies records against
//! this text too; the classify and extract stages show it for books. Nothing here decides what
//! a document is.

use crate::library::Library;
use crate::ocr::{ocr_cached, ocr_engine};
use crate::pipeline::{Report, Reporter, RunOptions, Stage, StoredIds, front_path, par_blocking, write_atomic};
use crate::Result;
use paperca_store::{FrontRecord, FrontTask};
use std::path::Path;
use std::time::Duration;

/// Documents this long get their front matter read (a book chapter is often 20–40 pages).
pub const FRONT_MIN_PAGES: i64 = 30;
/// Pages of front matter read.
pub const FRONT_PAGES: u32 = 12;
/// Cap on `front.txt`, in chars.
pub const FRONT_CHARS: usize = 16_000;
/// Bump when what is read or how changes. The OCR engine's version is appended.
pub const FRONT_VERSION: &str = "front-1";
const LAYER_TIMEOUT: Duration = Duration::from_secs(60);

/// The reader version stored with each blob: [`FRONT_VERSION`] plus the OCR engine, if any.
pub(crate) fn front_version() -> String {
    match ocr_engine() {
        Some(e) => format!("{FRONT_VERSION}+{}", e.version()),
        None => FRONT_VERSION.to_string(),
    }
}

pub(crate) enum FrontRead {
    Done(FrontRecord),
    /// No file could be read right now; stays queued.
    Skipped(String),
}

/// Front matter as page-marked text: `[page N]` lines let the model tell a series page from
/// the title page.
fn join_pages(pages: &[(u32, String)]) -> String {
    let mut out = String::new();
    for (n, t) in pages {
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        out.push_str(&format!("[page {n}]\n{t}\n\n"));
    }
    if let Some((i, _)) = out.char_indices().nth(FRONT_CHARS) {
        out.truncate(i);
    }
    out
}

/// Read one blob's front matter. Blocking.
pub(crate) fn read_front(task: &FrontTask, parsed: &Path, version: &str) -> FrontRead {
    let rec = |outcome: &str, ids: Option<String>| FrontRecord { version: version.to_string(), outcome: outcome.into(), identifiers_json: ids };
    let n = FRONT_PAGES.min(task.page_count.max(1) as u32);
    let want: Vec<u32> = (1..=n).collect();
    let mut last_io = String::from("no readable file");
    for (path, where_from) in &task.files {
        let p = Path::new(path);
        let layer = match paperca_pdf::extract_some_pages(p, Some(&want), Some(LAYER_TIMEOUT)) {
            Ok(l) => l,
            Err(paperca_pdf::Error::Io(e)) => {
                last_io = format!("{path}: {e}");
                continue;
            }
            Err(e) => {
                tracing::warn!("front matter of {}: {e}", task.sha256);
                return FrontRead::Done(rec("failed", None));
            }
        };
        let mut pages: Vec<(u32, String)> = layer.iter().map(|p| (p.n, p.text.clone())).collect();
        if let Some(engine) = ocr_engine() {
            let need = paperca_pdf::ocr_candidates(&layer, true);
            if !need.is_empty() {
                match ocr_cached(&*engine, parsed, &task.sha256, p, &need) {
                    Ok(res) => {
                        for o in res.into_iter().filter(|o| o.error.is_none()) {
                            if let Some(l) = layer.iter().find(|l| l.n == o.n)
                                && paperca_pdf::prefer_ocr(l, &o)
                                && let Some(slot) = pages.iter_mut().find(|(n, _)| *n == o.n)
                            {
                                slot.1 = o.text;
                            }
                        }
                    }
                    Err(e) => tracing::warn!("OCR of the front matter of {}: {e}", task.sha256),
                }
            }
        }
        let text = join_pages(&pages);
        if text.trim().is_empty() {
            return FrontRead::Done(rec("no_text", None));
        }
        let _ = write_atomic(&front_path(parsed, &task.sha256), text.as_bytes());
        let file_name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let found = StoredIds::from_found(&paperca_pdf::find_identifiers(&text, where_from.as_deref(), &file_name));
        let mut ids: StoredIds = task.identifiers_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
        let added = ids.absorb(found);
        let json = added.then(|| serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into()));
        return FrontRead::Done(rec("text", json));
    }
    FrontRead::Skipped(last_io)
}

impl Library {
    pub(crate) async fn stage_front(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let version = front_version();
        let tasks = crate::pipeline::only_these(
            &opts.only_sha,
            self.store.pipeline().front_queue(&version, FRONT_MIN_PAGES)?,
            |t| t.sha256.as_str(),
        );
        let total = tasks.len();
        if tasks.is_empty() {
            return Ok(());
        }
        rep.progress(Stage::Front, 0, total, None);
        let parsed = self.parsed_dir();
        let store = self.store.clone();
        let v2 = version.clone();
        let mut done = 0;
        par_blocking(
            &self.shared,
            tasks,
            opts.ocr_threads,
            move |t| read_front(t, &parsed, &v2),
            |_, task, res| {
                match res {
                    FrontRead::Done(rec) => {
                        match rec.outcome.as_str() {
                            "text" => r.front_read += 1,
                            "failed" => r.front_failed += 1,
                            _ => {}
                        }
                        if rec.identifiers_json.is_some() {
                            r.front_new_ids += 1;
                        }
                        store.pipeline().set_front(&task.sha256, &rec)?;
                    }
                    FrontRead::Skipped(e) => tracing::warn!("front matter skipped {}: {e}", task.sha256),
                }
                done += 1;
                rep.progress(Stage::Front, done, total, None);
                Ok(())
            },
        )
        .await?;
        rep.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_marked_and_blank_ones_dropped() {
        let t = join_pages(&[(1, "Focus on Structural Biology".into()), (2, "  ".into()), (3, "Cryo-Electron Tomography\nEdited by".into())]);
        assert_eq!(t, "[page 1]\nFocus on Structural Biology\n\n[page 3]\nCryo-Electron Tomography\nEdited by\n\n");
    }
}
