use crate::error::{Error, Result};
use crate::ids::{Identifiers, find_identifiers_in};
use crate::quality::{QualitySignals, TextQuality, measure};
use crate::xmp;
use pdf_inspector::{PdfOptions, PdfType};
use serde::Serialize;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PdfKind {
    TextBased,
    Scanned,
    ImageBased,
    Mixed,
}

impl From<PdfType> for PdfKind {
    fn from(t: PdfType) -> Self {
        match t {
            PdfType::TextBased => PdfKind::TextBased,
            PdfType::Scanned => PdfKind::Scanned,
            PdfType::ImageBased => PdfKind::ImageBased,
            PdfType::Mixed => PdfKind::Mixed,
        }
    }
}

/// Info dictionary merged with XMP (Info wins where both exist, since it is
/// what other tools read; XMP fills gaps).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DocInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    /// PDF date strings as written.
    pub creation_date: Option<String>,
    pub mod_date: Option<String>,
    /// DOI named by an explicit XMP DOI tag (`prism:doi`, `pdfx:doi`, ...).
    pub doi: Option<String>,
    /// Raw XMP packet text, if one was found uncompressed. Feeds
    /// identifier scanning.
    #[serde(skip)]
    pub xmp_raw: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfInfo {
    pub page_count: u32,
    pub kind: PdfKind,
    /// 1-indexed pages the text layer cannot be trusted on.
    pub pages_needing_ocr: Vec<u32>,
    pub info: DocInfo,
    /// Markdown-ish text of the first `head_pages` pages, capped.
    pub head_text: String,
    pub text_quality: TextQuality,
    pub quality_signals: QualitySignals,
}

impl PdfInfo {
    /// Identifiers from head text, XMP/Info and the caller-supplied download
    /// URL(s) and file name.
    pub fn identifiers(&self, where_from: Option<&str>, file_name: &str) -> Identifiers {
        let mut xmp_text = String::new();
        if let Some(d) = &self.info.doi {
            xmp_text.push_str(d);
            xmp_text.push('\n');
        }
        for s in [&self.info.subject, &self.info.keywords].into_iter().flatten() {
            xmp_text.push_str(s);
            xmp_text.push('\n');
        }
        if let Some(x) = &self.info.xmp_raw {
            xmp_text.push_str(x);
        }
        find_identifiers_in(&self.head_text, Some(&xmp_text), where_from, file_name)
    }
}

#[derive(Debug, Clone)]
pub struct InspectOptions {
    /// How many leading pages feed `head_text`. Default 2.
    pub head_pages: u32,
    /// Cap on `head_text` in chars. Default 12 000.
    pub head_chars: usize,
    /// Per-file wall-clock limit. Default 60 s. On expiry the worker thread is
    /// abandoned (Rust cannot kill it) and keeps running until it finishes.
    pub timeout: Option<Duration>,
    /// Password for encrypted files; `None` tries the empty user password.
    pub password: Option<String>,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self { head_pages: 2, head_chars: 12_000, timeout: Some(Duration::from_secs(60)), password: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageText {
    /// 1-indexed page number.
    pub n: u32,
    pub text: String,
    /// The text layer of this page cannot be trusted (pdf-inspector: no text, garbage,
    /// unmapped glyph ids): an OCR candidate.
    pub needs_ocr: bool,
}

/// Run `f` on a big-stack thread, containing panics and enforcing `timeout`.
pub(crate) fn guarded<T: Send + 'static>(
    timeout: Option<Duration>,
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("pdf-worker".into())
        .stack_size(64 << 20)
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
                let msg = p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".into());
                Err(Error::Panicked(msg))
            });
            let _ = tx.send(r);
        })?;
    match timeout {
        Some(t) => rx.recv_timeout(t).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => Error::Timeout(t),
            mpsc::RecvTimeoutError::Disconnected => Error::Panicked("worker vanished".into()),
        })?,
        None => rx.recv().map_err(|_| Error::Panicked("worker vanished".into()))?,
    }
}

pub(crate) fn truncate_chars(s: &mut String, max: usize) {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
    }
}

/// Inspect a PDF: page count, kind, metadata, head text and text quality.
pub fn inspect(path: &Path, opts: &InspectOptions) -> Result<PdfInfo> {
    let bytes = std::fs::read(path)?;
    let opts = opts.clone();
    let timeout = opts.timeout;
    guarded(timeout, move || inspect_bytes(&bytes, &opts))
}

fn inspect_bytes(bytes: &[u8], opts: &InspectOptions) -> Result<PdfInfo> {
    let head_pages = opts.head_pages.max(1);
    let mut po = PdfOptions::new().pages(1..=head_pages);
    if let Some(p) = &opts.password {
        po = po.password(p.clone());
    }
    let r = pdf_inspector::process_pdf_mem_with_options(bytes, po)?;
    let mut head = r.markdown.unwrap_or_default();
    let measured_pages = r.page_count.min(head_pages);
    let (text_quality, quality_signals) = measure(&head, measured_pages);
    truncate_chars(&mut head, opts.head_chars);

    let xmp = xmp::parse(bytes);
    let mut info = DocInfo {
        title: nonempty(r.title),
        author: nonempty(r.author),
        subject: nonempty(r.subject),
        keywords: nonempty(r.keywords),
        creator: nonempty(r.creator),
        producer: nonempty(r.producer),
        creation_date: r.creation_date,
        mod_date: r.mod_date,
        doi: None,
        xmp_raw: None,
    };
    if let Some(x) = xmp {
        info.title = info.title.or(x.title);
        info.author = info.author.or_else(|| (!x.creators.is_empty()).then(|| x.creators.join("; ")));
        info.subject = info.subject.or(x.description);
        info.doi = x.doi;
        info.xmp_raw = Some(x.raw);
    }
    Ok(PdfInfo {
        page_count: r.page_count,
        kind: r.pdf_type.into(),
        pages_needing_ocr: r.pages_needing_ocr,
        info,
        head_text: head,
        text_quality,
        quality_signals,
    })
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Full text, page by page (1-indexed), for the full-text index. Pages without
/// a usable text layer come back with empty text (OCR is a later tier).
pub fn extract_pages(path: &Path) -> Result<Vec<PageText>> {
    extract_pages_with(path, Some(Duration::from_secs(300)))
}

/// [`extract_pages`] with an explicit timeout (`None` = unlimited).
pub fn extract_pages_with(path: &Path, timeout: Option<Duration>) -> Result<Vec<PageText>> {
    extract_some_pages(path, None, timeout)
}

/// Text layer of the listed 1-indexed pages only (all pages for `None`), in page order.
/// A page beyond the end comes back empty with `needs_ocr` set.
pub fn extract_some_pages(path: &Path, pages: Option<&[u32]>, timeout: Option<Duration>) -> Result<Vec<PageText>> {
    let bytes = std::fs::read(path)?;
    let wanted: Option<Vec<u32>> = pages.map(|p| p.iter().filter(|&&n| n >= 1).map(|n| n - 1).collect());
    guarded(timeout, move || {
        Ok(to_pages(pdf_inspector::extract_pages_markdown_mem(&bytes, wanted.as_deref())?))
    })
}

fn to_pages(r: pdf_inspector::PagesExtractionResult) -> Vec<PageText> {
    let mut v: Vec<PageText> = r
        .pages
        .into_iter()
        .map(|p| PageText { n: p.page + 1, text: p.markdown, needs_ocr: p.needs_ocr })
        .collect();
    v.sort_by_key(|p| p.n);
    v
}
