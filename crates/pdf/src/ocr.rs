//! T1 OCR (DESIGN §7.3): text for pages without a usable text layer.
//!
//! macOS: CoreGraphics renders the page (crop box, page rotation honoured, white background,
//! 8-bit gray, long side [`RENDER_LONG_SIDE`] px) and Apple Vision's `VNRecognizeTextRequest`
//! reads it (accurate level, en-US + zh-Hans with automatic language detection, language
//! correction on). System frameworks only,
//! no model files. Windows: `Windows.Data.Pdf` renders and `Windows.Media.Ocr` reads, with
//! the installed OCR language pack (see `winrt`). Other platforms: [`ocr_available`] is false
//! and [`ocr_pages`] returns [`Error::OcrUnavailable`].
//!
//! Each page runs on its own guarded thread (panics contained, [`PAGE_TIMEOUT`]) inside an
//! autorelease pool. At most [`MAX_CONCURRENT_PAGES`] pages are recognised at once in the
//! whole process, whoever calls: OCR is CPU / Neural Engine heavy and this Mac is the user's
//! workstation.

use crate::error::{Error, Result};
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Long side of the rendered page in pixels (A4 at about 170 dpi).
pub const RENDER_LONG_SIDE: f64 = 2000.0;
/// Wall-clock limit for one page (render + recognise).
pub const PAGE_TIMEOUT: Duration = Duration::from_secs(60);
/// Limit for the process's first page: Vision then waits for the Neural Engine model to be
/// compiled by the system's shared `ANECompilerService`, which took over a minute while that
/// service was busy with other work (measured 2026-10-27).
pub const FIRST_PAGE_TIMEOUT: Duration = Duration::from_secs(300);

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
static WARM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The page limit that applies now.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn page_timeout() -> Duration {
    if WARM.load(std::sync::atomic::Ordering::Relaxed) { PAGE_TIMEOUT } else { FIRST_PAGE_TIMEOUT }
}
/// Pages recognised at the same time, process-wide.
pub const MAX_CONCURRENT_PAGES: usize = 2;
/// Engine id + settings. A different string means "OCR again": change it when the
/// rendering or the Vision settings change.
pub const VISION_VERSION: &str = "vision-1:accurate:auto(en-US,zh-Hans):lc:gray2000";
/// Languages offered to Vision's automatic detection.
#[cfg(not(windows))]
pub const LANGUAGES: [&str; 2] = ["en-US", "zh-Hans"];
#[cfg(windows)]
pub use crate::winrt::LANGUAGES;

/// What OCR read on one page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OcrPage {
    /// 1-indexed page number.
    pub n: u32,
    /// Recognised lines in the engine's reading order, joined with `\n`.
    pub text: String,
    /// Mean confidence of the lines (0-1), weighted by line length; 0 without text. Windows
    /// OCR reports none: its lines count as 1.
    pub confidence: f32,
    pub lines: u32,
    /// Why this page has no result (timeout, cannot render); `None` on success, also when
    /// the page simply has no text.
    pub error: Option<String>,
    /// The failure may not happen again (timeout, no free slot): worth retrying later.
    pub transient: bool,
}

/// An OCR backend (DESIGN §7.2). Vision now; PP-OCR or a test fake can implement it too.
pub trait OcrEngine: Send + Sync {
    /// Engine id and settings; stored with results so a change triggers a rerun.
    fn version(&self) -> &str;
    /// OCR the listed 1-indexed pages of `path`, in the order given. Pages beyond the end
    /// are left out. A page that fails comes back with `error` set; the whole call fails
    /// only when the file cannot be opened at all.
    fn ocr_pages(&self, path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>>;
}

/// Apple Vision on CoreGraphics renderings.
#[derive(Debug, Clone, Copy, Default)]
pub struct VisionOcr;

impl OcrEngine for VisionOcr {
    fn version(&self) -> &str {
        VISION_VERSION
    }
    fn ocr_pages(&self, path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>> {
        ocr_pages(path, pages)
    }
}

/// Windows.Media.Ocr on Windows.Data.Pdf renderings; the version names the language used.
#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct WindowsOcr {
    version: String,
}

#[cfg(windows)]
impl OcrEngine for WindowsOcr {
    fn version(&self) -> &str {
        &self.version
    }
    fn ocr_pages(&self, path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>> {
        ocr_pages(path, pages)
    }
}

/// The platform engine, if there is one.
#[cfg(not(windows))]
pub fn default_engine() -> Option<Arc<dyn OcrEngine>> {
    ocr_available().then(|| Arc::new(VisionOcr) as Arc<dyn OcrEngine>)
}

/// The platform engine, if an OCR language pack is installed.
#[cfg(windows)]
pub fn default_engine() -> Option<Arc<dyn OcrEngine>> {
    let langs = crate::inspect::guarded(Some(PAGE_TIMEOUT), || {
        crate::winrt::engines().map(|v| v.into_iter().map(|(_, tag)| tag).collect::<Vec<_>>().join("+"))
    })
    .ok()?;
    let version = format!("winocr-2:{langs}:cover:bgra{}", RENDER_LONG_SIDE as u32);
    Some(Arc::new(WindowsOcr { version }) as Arc<dyn OcrEngine>)
}

/// Whether this build can OCR: macOS with Vision, Windows with an OCR language pack.
pub fn ocr_available() -> bool {
    #[cfg(windows)]
    {
        crate::inspect::guarded(Some(PAGE_TIMEOUT), || Ok(crate::winrt::available())).unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        cfg!(target_os = "macos")
    }
}

/// OCR pages of `path` with the platform engine. See [`OcrEngine::ocr_pages`].
pub fn ocr_pages(path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>> {
    #[cfg(target_os = "macos")]
    {
        vision::ocr_pages(path, pages)
    }
    #[cfg(windows)]
    {
        winocr::ocr_pages(path, pages)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (path, pages);
        Err(Error::OcrUnavailable)
    }
}

/// OCR one region of page `n` (the reader's 框选翻译 on a scan). `region` is
/// `[left, top, right, bottom]` as fractions of the page as a viewer shows it (top-left origin).
pub fn ocr_region(path: &Path, n: u32, region: [f64; 4]) -> Result<OcrPage> {
    let [l, t, r, b] = region.map(|v| v.clamp(0.0, 1.0));
    if !(r > l && b > t) {
        return Err(Error::Ocr("empty region".into()));
    }
    #[cfg(target_os = "macos")]
    {
        vision::ocr_region(path, n, [l, t, r, b])
    }
    #[cfg(windows)]
    {
        winocr::ocr_region(path, n, [l, t, r, b])
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (path, n);
        Err(Error::OcrUnavailable)
    }
}

// ------------------------------------------------------------------ concurrency limit

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
static SLOTS: Slots = Slots { used: Mutex::new(0), freed: Condvar::new() };

/// One of the [`MAX_CONCURRENT_PAGES`] slots; released on drop (also by an abandoned,
/// timed-out worker when it finally finishes, since it is still using the CPU until then).
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) struct Slot(());

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
impl Slot {
    /// Wait at most `patience` for a free slot (a hung worker never frees its slot, and the
    /// callers must not hang with it).
    pub(crate) fn acquire(patience: Duration) -> Option<Slot> {
        let deadline = std::time::Instant::now() + patience;
        let mut used = SLOTS.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used >= MAX_CONCURRENT_PAGES {
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            used = SLOTS.freed.wait_timeout(used, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        *used += 1;
        Some(Slot(()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut used = SLOTS.used.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(1);
        SLOTS.freed.notify_one();
    }
}

/// Join recognised lines; mean confidence weighted by line length.
fn assemble(n: u32, lines: Vec<(String, f32)>) -> OcrPage {
    let (mut weight, mut sum) = (0f32, 0f32);
    let mut text = String::new();
    let mut count = 0;
    for (s, c) in lines {
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        let w = s.chars().count() as f32;
        weight += w;
        sum += w * c;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(s);
        count += 1;
    }
    OcrPage { n, text, confidence: if weight > 0.0 { sum / weight } else { 0.0 }, lines: count, ..Default::default() }
}

/// Each page on its own guarded thread, like Vision: the document is opened there, since
/// WinRT objects belong to the thread's apartment. The first page runs alone (the engine
/// loads its language model then).
#[cfg(windows)]
mod winocr {
    use super::*;
    use crate::inspect::guarded;
    use crate::winrt;

    pub(super) fn ocr_pages(path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(Error::Io(std::io::Error::other("not a file")));
        }
        let p = path.to_path_buf();
        let count = guarded(Some(PAGE_TIMEOUT), move || winrt::open(&p).and_then(|d| winrt::page_count(&d)))?;
        let mut out = Vec::with_capacity(pages.len());
        for &n in pages.iter().filter(|&&n| n >= 1 && n <= count) {
            let Some(slot) = Slot::acquire(page_timeout()) else {
                out.push(OcrPage { error: Some("OCR busy: no free slot".into()), transient: true, ..assemble(n, vec![]) });
                continue;
            };
            let p = path.to_path_buf();
            let r = guarded(Some(page_timeout()), move || {
                let _slot = slot;
                first_serialized(|| one(&p, n, None))
            });
            out.push(match r {
                Ok(p) => p,
                Err(e) => OcrPage {
                    transient: matches!(e, Error::Timeout(_)),
                    error: Some(e.to_string()),
                    ..assemble(n, vec![])
                },
            });
        }
        Ok(out)
    }

    pub(super) fn ocr_region(path: &Path, n: u32, region: [f64; 4]) -> Result<OcrPage> {
        let slot = Slot::acquire(page_timeout()).ok_or_else(|| Error::Ocr("OCR busy: no free slot".into()))?;
        let p = path.to_path_buf();
        guarded(Some(page_timeout()), move || {
            let _slot = slot;
            first_serialized(|| one(&p, n, Some(region)))
        })
    }

    /// Every recognizer reads the page upright; if the pick looks like sideways text (and it
    /// is the whole page), turned a quarter both ways too. See `winrt::Reading::pick`.
    fn one(path: &Path, n: u32, region: Option<[f64; 4]>) -> Result<OcrPage> {
        let doc = winrt::open(path)?;
        let page = winrt::render_for_ocr(&doc, n, RENDER_LONG_SIDE as u32)?;
        let engines = winrt::engines()?;
        let read = |turns: u8| -> Result<Vec<(usize, winrt::Reading)>> {
            let bmp = page.bitmap(if turns == 0 { region } else { None }, turns)?;
            engines.iter().enumerate().map(|(rank, (e, _))| Ok((rank, winrt::recognize(e, &bmp)?))).collect()
        };
        let mut readings = read(0)?;
        let upright = assemble(n, winrt::Reading::pick(readings.clone()).lines);
        if region.is_some() || !sideways(&upright) {
            return Ok(upright);
        }
        for turns in [1, 3] {
            readings.extend(read(turns)?);
        }
        Ok(assemble(n, winrt::Reading::pick(readings).lines))
    }

    /// Nothing read, or lines of a few characters each: what text turned a quarter gives
    /// when read upright (a column of stray glyphs). Upright print averages far more.
    pub(super) fn sideways(p: &OcrPage) -> bool {
        p.lines == 0 || p.text.chars().filter(|c| !c.is_whitespace()).count() < 4 * p.lines as usize
    }

    fn first_serialized<T>(f: impl FnOnce() -> T) -> T {
        static FIRST: Mutex<()> = Mutex::new(());
        if WARM.load(std::sync::atomic::Ordering::Acquire) {
            return f();
        }
        let _g = FIRST.lock().unwrap_or_else(|e| e.into_inner());
        let r = f();
        WARM.store(true, std::sync::atomic::Ordering::Release);
        r
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn stray_glyphs_look_sideways() {
            assert!(sideways(&assemble(1, vec![])));
            assert!(sideways(&assemble(1, ["E", "0", "匚", "0"].map(|s| (s.to_string(), 1.0)).to_vec())));
            assert!(!sideways(&assemble(1, vec![("Bone formation in experimental".into(), 1.0), ("基于深度学习".into(), 1.0)])));
        }
    }
}

#[cfg(target_os = "macos")]
mod vision {
    use super::*;
    use crate::inspect::guarded;
    use objc2::AnyThread;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider, CGImage,
        CGImageAlphaInfo, CGInterpolationQuality, CGPDFBox, CGPDFDocument, CGPDFPage,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSString};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };
    use std::ffi::CString;

    pub(super) fn ocr_pages(path: &Path, pages: &[u32]) -> Result<Vec<OcrPage>> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(Error::Io(std::io::Error::other("not a file")));
        }
        let cpath = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| Error::Ocr("path contains a NUL byte".into()))?;
        let count = guarded(Some(PAGE_TIMEOUT), {
            let cpath = cpath.clone();
            move || autoreleasepool(|_| open(&cpath).map(|d| CGPDFDocument::number_of_pages(Some(&d)) as u32))
        })?;
        let mut out = Vec::with_capacity(pages.len());
        for &n in pages.iter().filter(|&&n| n >= 1 && n <= count) {
            let Some(slot) = Slot::acquire(page_timeout()) else {
                out.push(OcrPage { error: Some("OCR busy: no free slot".into()), transient: true, ..assemble(n, vec![]) });
                continue;
            };
            let cpath = cpath.clone();
            let r = guarded(Some(page_timeout()), move || {
                let _slot = slot;
                autoreleasepool(|_| ocr_one(&cpath, n))
            });
            out.push(match r {
                Ok(p) => p,
                Err(e) => OcrPage {
                    transient: matches!(e, Error::Timeout(_)),
                    error: Some(e.to_string()),
                    ..assemble(n, vec![])
                },
            });
        }
        Ok(out)
    }

    fn open(cpath: &CString) -> Result<CFRetained<CGPDFDocument>> {
        // SAFETY: a valid NUL-terminated path.
        let provider = unsafe { CGDataProvider::with_filename(cpath.as_ptr()) }
            .ok_or_else(|| Error::Ocr("cannot open file".into()))?;
        let doc = CGPDFDocument::with_provider(Some(&provider)).ok_or_else(|| Error::NotAPdf("CoreGraphics".into()))?;
        if CGPDFDocument::is_encrypted(Some(&doc)) && !CGPDFDocument::is_unlocked(Some(&doc)) {
            return Err(Error::Encrypted);
        }
        Ok(doc)
    }

    fn ocr_one(cpath: &CString, n: u32) -> Result<OcrPage> {
        let doc = open(cpath)?;
        let img = render(&doc, n)?;
        let lines = first_serialized(|| recognize(&img, None))?;
        Ok(assemble(n, lines))
    }

    pub(super) fn ocr_region(path: &Path, n: u32, [l, t, r, b]: [f64; 4]) -> Result<OcrPage> {
        let cpath = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| Error::Ocr("path contains a NUL byte".into()))?;
        let slot = Slot::acquire(page_timeout()).ok_or_else(|| Error::Ocr("OCR busy: no free slot".into()))?;
        guarded(Some(page_timeout()), move || {
            let _slot = slot;
            autoreleasepool(|_| {
                let doc = open(&cpath)?;
                let img = render(&doc, n)?;
                // Vision's region is normalised with a bottom-left origin.
                let roi = CGRect::new(CGPoint::new(l, 1.0 - b), CGSize::new(r - l, b - t));
                let lines = first_serialized(|| recognize(&img, Some(roi)))?;
                Ok(assemble(n, lines))
            })
        })
    }

    /// Page `n` as an 8-bit gray image on white, long side [`RENDER_LONG_SIDE`] px.
    fn render(doc: &CGPDFDocument, n: u32) -> Result<CFRetained<CGImage>> {
        let page = CGPDFDocument::page(Some(doc), n as usize).ok_or_else(|| Error::Ocr(format!("no page {n}")))?;
        let crop = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let rot = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(360);
        let (w, h) = if rot % 180 == 90 {
            (crop.size.height, crop.size.width)
        } else {
            (crop.size.width, crop.size.height)
        };
        if !(w >= 1.0 && h >= 1.0) {
            return Err(Error::Ocr(format!("page {n} has an empty crop box")));
        }
        let scale = RENDER_LONG_SIDE / w.max(h);
        let (pw, ph) = (((w * scale).round() as usize).max(1), ((h * scale).round() as usize).max(1));
        let space = CGColorSpace::new_device_gray().ok_or_else(|| Error::Ocr("no gray color space".into()))?;
        // SAFETY: null data lets CoreGraphics allocate the buffer; 8 bpc gray, no alpha.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), pw, ph, 8, 0, Some(&space), CGImageAlphaInfo::None.0)
        }
        .ok_or_else(|| Error::Ocr(format!("cannot create a {pw}x{ph} bitmap")))?;
        let c = Some(&*ctx);
        CGContext::set_gray_fill_color(c, 1.0, 1.0);
        CGContext::fill_rect(c, CGRect::new(CGPoint::ZERO, CGSize::new(pw as f64, ph as f64)));
        CGContext::set_interpolation_quality(c, CGInterpolationQuality::High);
        CGContext::scale_ctm(c, scale, scale);
        // Maps the crop box, rotated by the page's /Rotate, onto (0,0,w,h) (no scaling needed:
        // same size), so the image is upright as a viewer shows it.
        let t = CGPDFPage::drawing_transform(
            Some(&page),
            CGPDFBox::CropBox,
            CGRect::new(CGPoint::ZERO, CGSize::new(w, h)),
            0,
            true,
        );
        CGContext::concat_ctm(c, t);
        CGContext::clip_to_rect(c, crop);
        CGContext::draw_pdf_page(c, Some(&page));
        CGBitmapContextCreateImage(c).ok_or_else(|| Error::Ocr("cannot snapshot the bitmap".into()))
    }

    /// The process's first Vision request runs alone (it waits for the Neural Engine model
    /// compile, see [`FIRST_PAGE_TIMEOUT`]); later ones run in parallel.
    fn first_serialized<T>(f: impl FnOnce() -> T) -> T {
        static FIRST: Mutex<()> = Mutex::new(());
        if WARM.load(std::sync::atomic::Ordering::Acquire) {
            return f();
        }
        let _g = FIRST.lock().unwrap_or_else(|e| e.into_inner());
        let r = f();
        WARM.store(true, std::sync::atomic::Ordering::Release);
        r
    }

    fn recognize(img: &CGImage, roi: Option<CGRect>) -> Result<Vec<(String, f32)>> {
        let opts: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> = NSDictionary::new();
        // SAFETY: an empty options dictionary is valid.
        let handler =
            unsafe { VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), img, &opts) };
        let req = VNRecognizeTextRequest::new();
        req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        req.setUsesLanguageCorrection(true);
        // Measured 2026-10-27: with a fixed language list Vision runs the first language's
        // recognizer only. zh-Hans first turns English punctuation full-width ("，", "（") and
        // drops confidence to ~0.5; en-US first loses Chinese entirely. Automatic detection
        // over both reads either correctly.
        req.setAutomaticallyDetectsLanguage(true);
        let langs: Retained<NSArray<NSString>> =
            NSArray::from_retained_slice(&LANGUAGES.map(NSString::from_str));
        req.setRecognitionLanguages(&langs);
        if let Some(roi) = roi {
            // SAFETY: a normalised rectangle inside the unit square.
            unsafe { req.setRegionOfInterest(roi) };
        }
        let as_req: Retained<VNRequest> = Retained::into_super(Retained::into_super(req.clone()));
        let reqs = NSArray::from_retained_slice(&[as_req]);
        handler
            .performRequests_error(&reqs)
            .map_err(|e| Error::Ocr(format!("Vision: {}", e.localizedDescription())))?;
        let mut lines = Vec::new();
        if let Some(results) = req.results() {
            for i in 0..results.count() {
                let cands = results.objectAtIndex(i).topCandidates(1);
                if let Some(best) = cands.firstObject() {
                    lines.push((best.string().to_string(), best.confidence()));
                }
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assemble_weights_confidence_and_skips_blank_lines() {
        let p = assemble(3, vec![("ab".into(), 1.0), ("  ".into(), 0.1), ("abcdef".into(), 0.5)]);
        assert_eq!(p.n, 3);
        assert_eq!(p.text, "ab\nabcdef");
        assert_eq!(p.lines, 2);
        assert!((p.confidence - (2.0 + 3.0) / 8.0).abs() < 1e-6);
        let e = assemble(1, vec![]);
        assert_eq!((e.text.as_str(), e.confidence, e.lines), ("", 0.0, 0));
    }

    #[test]
    fn an_empty_region_is_refused_before_reading_the_file() {
        let e = ocr_region(Path::new("/nonexistent.pdf"), 1, [0.5, 0.2, 0.5, 0.8]).unwrap_err();
        assert!(e.to_string().contains("empty region"), "{e}");
    }

    #[test]
    fn slots_cap_concurrency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let hs: Vec<_> = (0..6)
            .map(|_| {
                let (live, peak) = (live.clone(), peak.clone());
                std::thread::spawn(move || {
                    let _s = Slot::acquire(Duration::from_secs(10)).unwrap();
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    live.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= MAX_CONCURRENT_PAGES);
    }
}
