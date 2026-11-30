//! Pipeline stage `classify`: for PDFs metadata could not turn into a work, decide whether they
//! look like papers (DESIGN §6.3).
//!
//! Order of evidence, strongest first:
//! 1. an identifier (DOI, arXiv, ...) in the file name or the download origin: deterministic
//!    format parsing, never overruled by a model (`decided_by = identifier`);
//! 2. the first-page text, judged by the local model together with the file name (`head`);
//! 3. only when there is no readable text (scans), the file name alone (`name`). The name may
//!    promote a scan to "paper" but never dismiss it: on real data it called a Biophysical
//!    Journal scan (`biophysj00039-0484.pdf`) not a paper. Those stay unsure until OCR reads
//!    the first page.
//!
//! Results are stored in the blob row with the judge's version string and are redone only
//! when that version changes.
//!
//! Books (DESIGN §6.5.2): what the first-page judge calls a book or chapter is not a paper, but
//! a scholarly book belongs in the library too. A second question, from the start of the front
//! matter (stage `front`), tells scholarly books (monographs, textbooks, protocol collections,
//! proceedings, their chapters) from game rulebooks, fiction and office manuals; scholarly ones
//! become extraction candidates.

use crate::judge::{DOC_SUPPLEMENT, LABEL_PAPER, LABEL_UNSURE, ListingInfo, PaperJudge};
use crate::library::Library;
use crate::pipeline::{Reporter, Report, RunOptions, Stage, front_path, head_path, par_blocking};
use crate::Result;
use paperca_pdf::Identifiers;
use paperca_store::{ClassifyRecord, ClassifyTask};
use std::path::Path;

/// p_paper given to a file that carries an identifier.
pub const IDENTIFIER_P: f32 = 0.95;

/// Identifiers in a file name and a download origin (no file content is read). `None` when
/// there are none.
pub fn name_identifiers(file_name: &str, where_from: Option<&str>) -> Option<Identifiers> {
    let ids = paperca_pdf::find_identifiers("", where_from, file_name);
    (!ids.is_empty()).then_some(ids)
}

fn file_name_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The listing the name-only judgment sees for a local file.
pub(crate) fn local_listing(path: &str, size: i64, where_from: Option<&str>) -> ListingInfo {
    let p = Path::new(path);
    ListingInfo {
        file_name: file_name_of(path),
        folder_path: p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
        size_bytes: size.max(0) as u64,
        spotlight_title: None,
        spotlight_authors: None,
        where_from: where_from.map(str::to_string),
    }
}

/// Judge one blob. `None`: the judge could not answer, nothing is stored and it is retried.
pub(crate) fn decide(
    judge: &dyn PaperJudge,
    version: &str,
    task: &ClassifyTask,
    parsed: &Path,
) -> Option<ClassifyRecord> {
    let rec = |label: &str, p: f32, conf: f32, by: &str, doc_type: Option<String>| ClassifyRecord {
        label: label.into(),
        p_paper: f64::from(p),
        confidence: f64::from(conf),
        decided_by: by.into(),
        doc_type,
        version: version.into(),
    };
    // 1. identifier in the name or origin of any file holding these bytes
    for (path, where_from) in &task.files {
        if name_identifiers(&file_name_of(path), where_from.as_deref()).is_some() {
            return Some(rec(LABEL_PAPER, IDENTIFIER_P, IDENTIFIER_P, "identifier", None));
        }
    }
    let (path, where_from) = task.files.first()?;
    let file_name = file_name_of(path);
    // 2. the first page
    let head = std::fs::read_to_string(head_path(parsed, &task.sha256)).unwrap_or_default();
    if !head.trim().is_empty() {
        let a = judge.try_doc_type_from_head(&head, &file_name)?;
        return Some(rec(&a.paper_label, a.p_paper, a.confidence, "head", Some(a.label)));
    }
    // 3. nothing readable: the name alone
    let v = judge.try_likely_paper_from_listing(&local_listing(path, task.size, where_from.as_deref()))?;
    let label = match v.label.as_str() {
        LABEL_PAPER => LABEL_PAPER,
        _ => LABEL_UNSURE,
    };
    Some(rec(label, v.p_paper, v.confidence, "name", v.supplementary.then(|| DOC_SUPPLEMENT.to_string())))
}

/// The text the book question sees: the front matter, else the head text.
fn book_text(parsed: &Path, sha: &str) -> String {
    std::fs::read_to_string(front_path(parsed, sha))
        .ok()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| std::fs::read_to_string(head_path(parsed, sha)).ok())
        .unwrap_or_default()
}

impl Library {
    /// The book question for documents judged a book or chapter (see the module docs).
    async fn classify_books(&self, opts: &RunOptions, r: &mut Report) -> Result<()> {
        let judge = self.icloud_deps().judge;
        let Some(version) = judge.book_version() else { return Ok(()) };
        let tasks = crate::pipeline::only_these(&opts.only_sha, self.store.pipeline().book_queue(&version)?, |t| t.0.as_str());
        if tasks.is_empty() {
            return Ok(());
        }
        let parsed = self.parsed_dir();
        let store = self.store.clone();
        par_blocking(
            &self.shared,
            tasks,
            opts.classify_threads,
            move |(sha, path): &(String, String)| {
                let text = book_text(&parsed, sha);
                if text.trim().is_empty() {
                    return None;
                }
                judge.try_book_kind(&text, &file_name_of(path))
            },
            |_, (sha, _), res| {
                if let Some(a) = res {
                    store.pipeline().set_book_kind(sha, &a.label, f64::from(a.p_scholarly), &version)?;
                    r.books_judged += 1;
                    if a.label == crate::judge::BOOK_SCHOLARLY {
                        r.books_scholarly += 1;
                    }
                }
                Ok(())
            },
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn stage_classify(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        self.classify_paper_or_not(opts, rep, r).await?;
        if !self.cancelled() {
            self.classify_books(opts, r).await?;
            rep.changed();
        }
        Ok(())
    }

    async fn classify_paper_or_not(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let judge = self.icloud_deps().judge;
        // A placeholder judge has no version: its answers would be noise, so skip the stage.
        let Some(version) = judge.version() else { return Ok(()) };
        let tasks = crate::pipeline::only_these(&opts.only_sha, self.store.pipeline().classify_queue(&version)?, |t| t.sha256.as_str());
        let total = tasks.len();
        rep.progress(Stage::Classify, 0, total, None);
        if tasks.is_empty() {
            return Ok(());
        }
        let parsed = self.parsed_dir();
        let store = self.store.clone();
        let mut done = 0;
        par_blocking(
            &self.shared,
            tasks,
            opts.classify_threads,
            move |t| decide(&*judge, &version, t, &parsed),
            |_, task, res| {
                match res {
                    Some(rec) => {
                        store.pipeline().set_classification(&task.sha256, &rec)?;
                        r.classified += 1;
                    }
                    None => r.classify_failed += 1,
                }
                done += 1;
                rep.progress(Stage::Classify, done, total, None);
                if done % 25 == 0 {
                    rep.changed();
                }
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
    use crate::judge::{DocTypeAnswer, LABEL_NOT_PAPER, Verdict};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        head_calls: AtomicUsize,
        name_calls: AtomicUsize,
        fail: bool,
    }

    impl PaperJudge for Fake {
        fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
            self.name_calls.fetch_add(1, Ordering::SeqCst);
            Verdict { confidence: 0.95, ..Verdict::new(0.05, LABEL_NOT_PAPER) }
        }
        fn doc_type_from_head(&self, _: &str, _: &str) -> DocTypeAnswer {
            self.head_calls.fetch_add(1, Ordering::SeqCst);
            DocTypeAnswer {
                label: "journal_article".into(),
                probabilities: BTreeMap::new(),
                confidence: 0.8,
                p_paper: 0.9,
                paper_label: LABEL_PAPER.into(),
            }
        }
        fn try_doc_type_from_head(&self, h: &str, f: &str) -> Option<DocTypeAnswer> {
            (!self.fail).then(|| self.doc_type_from_head(h, f))
        }
        fn version(&self) -> Option<String> {
            Some("test-v1".into())
        }
    }

    fn fake() -> Fake {
        Fake { head_calls: AtomicUsize::new(0), name_calls: AtomicUsize::new(0), fail: false }
    }

    fn task(path: &str, wf: Option<&str>) -> ClassifyTask {
        ClassifyTask { sha256: "abc".into(), size: 10, pdf_title: None, files: vec![(path.into(), wf.map(Into::into))] }
    }

    #[test]
    fn identifier_in_name_or_origin_wins_without_any_model_call() {
        let j = fake();
        let dir = std::env::temp_dir();
        for t in [
            task("/x/s41586-024-07488-9.pdf", None),
            task("/x/2302.04761.pdf", None),
            task("/x/2026.10.14.759080v1.full.pdf", None),
            task("/x/download.pdf", Some("https://arxiv.org/pdf/1706.03762")),
        ] {
            let r = decide(&j, "v", &t, &dir).unwrap();
            assert_eq!((r.label.as_str(), r.decided_by.as_str()), ("paper", "identifier"), "{t:?}");
            assert!((r.p_paper - 0.95).abs() < 1e-6);
        }
        assert_eq!(j.head_calls.load(Ordering::SeqCst) + j.name_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn head_text_is_judged_and_the_name_step_is_skipped() {
        let j = fake();
        let dir = std::env::temp_dir().join(format!("paperca-classify-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("abc")).unwrap();
        std::fs::write(dir.join("abc/head.txt"), "A Study of Things\nAbstract We show").unwrap();
        let r = decide(&j, "v", &task("/x/report.pdf", None), &dir).unwrap();
        assert_eq!((r.decided_by.as_str(), r.doc_type.as_deref()), ("head", Some("journal_article")));
        assert_eq!(j.head_calls.load(Ordering::SeqCst), 1);
        assert_eq!(j.name_calls.load(Ordering::SeqCst), 0);
        // the judge cannot answer: nothing to store
        let bad = Fake { fail: true, ..fake() };
        assert!(decide(&bad, "v", &task("/x/report.pdf", None), &dir).is_none());
    }

    #[test]
    fn no_text_falls_back_to_the_name() {
        let j = fake();
        let dir = std::env::temp_dir().join("paperca-classify-nohead");
        let r = decide(&j, "v", &task("/x/scan0034.pdf", None), &dir).unwrap();
        // The name alone never dismisses a local scan.
        assert_eq!((r.decided_by.as_str(), r.label.as_str()), ("name", "unsure"));
        assert_eq!(j.name_calls.load(Ordering::SeqCst), 1);
    }
}
