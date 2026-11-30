//! The real [`PaperJudge`]: the local chooser (llama.cpp sidecar, `crates/chooser`).
//!
//! The judge trait is synchronous (it runs on blocking worker threads), the chooser is async,
//! so the adapter owns a small private tokio runtime that also hosts the sidecar's child
//! process and its idle monitor. Every chooser call is logged into `chooser_calls`.

use crate::judge::{
    BOOK_OTHER, BOOK_SCHOLARLY, BookAnswer, DocTypeAnswer, LABEL_NOT_PAPER, LABEL_UNSURE, ListingInfo, PaperJudge, Verdict,
};
use crate::library::Library;
use crate::now_ms;
use paperca_chooser::{
    BOOK_KIND_VERSION, CHOOSER_VERSION, CallRecord, Chooser, ChooserConfig, PaperLabel, SidecarConfig, clip_chars, label_from_p,
};
use paperca_store::{ChooserCallRecord, Store};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

/// Characters of first-page text the model sees (measured best: 600).
pub const HEAD_CHARS: usize = 600;
/// From the file name alone, "not a paper" needs at least this confidence; below it the file
/// is "unsure". (Name-only judging is confidently wrong for files named by identifier alone.)
pub const NAME_ONLY_NOT_PAPER_MIN_CONFIDENCE: f32 = 0.9;
/// Characters of front matter the book question sees (series page, half-title, title page).
pub const BOOK_FRONT_CHARS: usize = 1500;
/// A book is scholarly from this probability on (same bar as a paper, `PAPER_MIN`). A
/// "scholarly" verdict sends the front matter to the cloud model, so a coin flip is not
/// enough: on real data an institute's finance handbook scored exactly 0.5.
pub const BOOK_SCHOLARLY_MIN: f32 = 0.6;

pub struct ChooserJudge {
    rt: tokio::runtime::Runtime,
    chooser: &'static Chooser,
}

fn log_call(store: &Store, rec: &CallRecord) {
    let answer: String = rec.options.get(rec.answer.choice).map(|o| o.chars().take(60).collect()).unwrap_or_default();
    let call = ChooserCallRecord {
        at: now_ms(),
        question_id: rec.question_id.clone(),
        kind: rec.kind.to_string(),
        version: CHOOSER_VERSION.to_string(),
        state: rec.state.clone(),
        options_json: serde_json::to_string(&rec.options).unwrap_or_default(),
        runs_json: serde_json::to_string(&rec.runs).unwrap_or_default(),
        probabilities_json: serde_json::to_string(&rec.answer.probabilities).unwrap_or_default(),
        choice: rec.answer.choice as i64,
        answer,
        confidence: f64::from(rec.answer.confidence),
        label_mass: f64::from(rec.answer.label_mass),
        temperature: f64::from(rec.temperature),
        ms: rec.ms as i64,
    };
    if let Err(e) = store.chooser_calls().record(&call) {
        tracing::warn!("chooser call log: {e}");
    }
}

impl ChooserJudge {
    /// Process-wide chooser whose app data (models, logs, pid file) lives in `data_dir` and whose
    /// calls are logged into `store`. A llama-server left over from a killed run is stopped first.
    pub fn new(store: Store, data_dir: &std::path::Path) -> std::io::Result<Self> {
        paperca_chooser::sweep_orphan(data_dir);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("paperca-chooser")
            .enable_all()
            .build()?;
        let cfg = ChooserConfig {
            sidecar: SidecarConfig { app_data_dir: Some(data_dir.to_path_buf()), ..Default::default() },
            ..Default::default()
        };
        let chooser = Chooser::init_shared(cfg, move |rec| log_call(&store, rec));
        Ok(ChooserJudge { rt, chooser })
    }

    /// Stop the llama-server now. Safe to call from any thread, inside a runtime or not.
    pub fn shutdown(&self) {
        let (handle, chooser) = (self.rt.handle().clone(), self.chooser);
        let _ = std::thread::spawn(move || handle.block_on(chooser.shutdown())).join();
    }

    fn run<T>(&self, f: impl std::future::Future<Output = paperca_chooser::Result<T>>) -> Option<T> {
        match self.rt.handle().block_on(f) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("local model unavailable: {e}");
                None
            }
        }
    }
}

impl PaperJudge for ChooserJudge {
    fn likely_paper_from_listing(&self, info: &ListingInfo) -> Verdict {
        self.try_likely_paper_from_listing(info).unwrap_or_else(Verdict::unsure)
    }

    fn doc_type_from_head(&self, head_text: &str, file_name: &str) -> DocTypeAnswer {
        self.try_doc_type_from_head(head_text, file_name).unwrap_or_else(DocTypeAnswer::not_scholarly)
    }

    fn try_likely_paper_from_listing(&self, info: &ListingInfo) -> Option<Verdict> {
        let listing = paperca_chooser::ListingInfo {
            file_name: info.file_name.clone(),
            folder_path: info.folder_path.clone(),
            size_bytes: info.size_bytes,
            spotlight_title: info.spotlight_title.clone(),
            spotlight_authors: info.spotlight_authors.clone(),
            where_from: info.where_from.clone(),
        };
        let v = self.run(self.chooser.likely_paper_from_listing(&listing))?;
        // Name only: "not a paper" (a supplement counts) only when the model is sure.
        let decisive = v.confidence >= NAME_ONLY_NOT_PAPER_MIN_CONFIDENCE;
        let (label, supplementary) = if v.supplementary {
            if decisive { (LABEL_NOT_PAPER, true) } else { (LABEL_UNSURE, false) }
        } else {
            match v.label {
                PaperLabel::NotPaper if !decisive => (LABEL_UNSURE, false),
                l => (l.as_str(), false),
            }
        };
        Some(Verdict { p_paper: v.p_paper, label: label.into(), confidence: v.confidence, supplementary })
    }

    fn try_doc_type_from_head(&self, head_text: &str, file_name: &str) -> Option<DocTypeAnswer> {
        let head = clip_chars(head_text, HEAD_CHARS);
        let a = self.run(self.chooser.doc_type_from_head(&head, file_name))?;
        let probabilities: BTreeMap<String, f32> =
            a.probabilities.iter().map(|(d, p)| (d.as_str().to_string(), *p)).collect();
        Some(DocTypeAnswer {
            label: a.doc_type.as_str().to_string(),
            probabilities,
            confidence: a.confidence,
            p_paper: a.p_paper,
            paper_label: label_from_p(a.p_paper).as_str().to_string(),
        })
    }

    fn try_book_kind(&self, front_text: &str, file_name: &str) -> Option<BookAnswer> {
        let front = clip_chars(front_text, BOOK_FRONT_CHARS);
        let a = self.run(self.chooser.book_kind(&front, file_name))?;
        let label = if a.p_scholarly >= BOOK_SCHOLARLY_MIN { BOOK_SCHOLARLY } else { BOOK_OTHER };
        Some(BookAnswer { p_scholarly: a.p_scholarly, label: label.into(), confidence: a.confidence })
    }

    fn book_version(&self) -> Option<String> {
        Some(format!("{CHOOSER_VERSION}/{BOOK_KIND_VERSION}"))
    }

    fn version(&self) -> Option<String> {
        Some(CHOOSER_VERSION.to_string())
    }
}

static LOCAL_JUDGE: OnceLock<Arc<ChooserJudge>> = OnceLock::new();

/// Wire the local chooser into `lib` as its [`PaperJudge`]. Call once at startup (app and CLI);
/// returns `None` if the private runtime could not start.
pub fn install_local_judge(lib: &Library) -> Option<Arc<ChooserJudge>> {
    if let Some(j) = LOCAL_JUDGE.get() {
        lib.set_paper_judge(j.clone());
        return Some(j.clone());
    }
    match ChooserJudge::new(lib.store().clone(), lib.data_dir()) {
        Ok(j) => {
            let j = Arc::new(j);
            let _ = LOCAL_JUDGE.set(j.clone());
            lib.set_paper_judge(j.clone());
            Some(j)
        }
        Err(e) => {
            tracing::warn!("local judge not started: {e}");
            None
        }
    }
}

/// Stop the llama-server if the local judge was installed. Call at app exit.
pub fn shutdown_local_judge() {
    if let Some(j) = LOCAL_JUDGE.get() {
        j.shutdown();
    }
}
