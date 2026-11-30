//! Windows backend for page pictures and T1 OCR, from the Windows Runtime: `Windows.Data.Pdf`
//! renders a page (Direct2D, on the GPU when there is one; crop box, `/Rotate` honoured, on
//! white) and `Windows.Media.Ocr` reads it with the installed OCR language pack. System
//! components only, no model files.
//!
//! A recognizer reads one language, and each reads the other's script badly: measured
//! 2026-10-29, the Chinese one turns English italics and digits into look-alike characters
//! ("@四79"), the English one keeps only the digits of a Chinese page. There is no automatic
//! detection and no confidence, so every installed recognizer of [`LANGUAGES`] reads the page
//! and the reading whose words cover clearly the most of the image wins (see
//! [`Reading::pick`]); a recognizer that cannot read the script finds little to box. Lines count
//! as confidence 1. Unlike Vision it reads only upright text, so a page whose upright readings
//! look sideways (see `ocr::winocr::sideways`) is read turned a quarter both ways too (a
//! sideways scan, or a page whose `/Rotate` turns its text). Upside-down text is not
//! corrected: it boxes as much as upright text and reads as garbage. CJK comes back as one
//! "word" per character, so words are joined with a space only where both sides are not CJK.

use crate::error::{Error, Result};
use std::path::Path;
use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapBounds, BitmapDecoder, BitmapEncoder, BitmapPixelFormat, BitmapRotation, BitmapTransform,
    ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::UI::Color;
use windows::core::HSTRING;

/// OCR languages, in the order that breaks a tie (BCP-47, as the language packs name them).
pub const LANGUAGES: [&str; 2] = ["en-US", "zh-Hans-CN"];

/// A later recognizer's reading must cover this many times the area of an earlier one's to
/// win: on a page in the earlier one's script both box about the same words.
const COVER_MARGIN: f64 = 1.3;

/// The calling thread joins the multithreaded apartment (WinRT objects need one). Harmless
/// when it already has.
///
/// The MTA itself is kept for the life of the process: each page runs on a short-lived
/// thread, and when the last MTA thread exits COM tears the apartment down, while the
/// windows crate keeps the activation factories it cached — the next call through one
/// crashed with an access violation (measured 2026-10-29).
fn apartment() {
    use windows::Win32::System::Com::CoIncrementMTAUsage;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
    static KEEP_MTA: std::sync::Once = std::sync::Once::new();
    // SAFETY: plain initialisation calls; the MTA cookie is deliberately never released.
    KEEP_MTA.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    // SAFETY: as above; RPC_E_CHANGED_MODE (an STA thread) is fine too.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

fn werr(what: &str, e: windows::core::Error) -> Error {
    Error::Ocr(format!("{what}: {}", e.message()))
}

/// Open `path`. A password-protected file is [`Error::Encrypted`].
pub(crate) fn open(path: &Path) -> Result<PdfDocument> {
    apartment();
    let abs = std::path::absolute(path)?;
    if !abs.is_file() {
        return Err(Error::Io(std::io::Error::other("not a file")));
    }
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(abs.as_os_str()))
        .and_then(|op| op.join())
        .map_err(|e| werr("cannot open file", e))?;
    match PdfDocument::LoadFromFileAsync(&file).and_then(|op| op.join()) {
        Ok(d) => Ok(d),
        // ERROR_WRONG_PASSWORD
        Err(e) if e.code().0 as u32 == 0x8007_052B => Err(Error::Encrypted),
        Err(e) => Err(Error::NotAPdf(format!("Windows.Data.Pdf: {}", e.message()))),
    }
}

pub(crate) fn page_count(doc: &PdfDocument) -> Result<u32> {
    doc.PageCount().map_err(|e| werr("page count", e))
}

fn page(doc: &PdfDocument, n: u32) -> Result<PdfPage> {
    let count = page_count(doc)?;
    if n == 0 || n > count {
        return Err(Error::Ocr(format!("no page {n}")));
    }
    doc.GetPage(n - 1).map_err(|e| werr(&format!("page {n}"), e))
}

/// Page `n` rendered upright on white with its long side `long_side` px, as an image file
/// (`png`: PNG, else the default BMP) in memory.
fn render_stream(doc: &PdfDocument, n: u32, long_side: u32, png: bool) -> Result<InMemoryRandomAccessStream> {
    let p = page(doc, n)?;
    // Size: the crop box as shown, rotation applied.
    let size = p.Size().map_err(|e| werr("page size", e))?;
    if !(size.Width >= 1.0 && size.Height >= 1.0) {
        return Err(Error::Ocr(format!("page {n} has an empty crop box")));
    }
    let opts = PdfPageRenderOptions::new().map_err(|e| werr("render options", e))?;
    let set = || -> windows::core::Result<()> {
        // Only the long side: the other follows the page's aspect.
        if size.Width >= size.Height {
            opts.SetDestinationWidth(long_side)?;
        } else {
            opts.SetDestinationHeight(long_side)?;
        }
        opts.SetBackgroundColor(Color { A: 255, R: 255, G: 255, B: 255 })?;
        opts.SetIsIgnoringHighContrast(true)?;
        if png {
            opts.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
        }
        Ok(())
    };
    set().map_err(|e| werr("render options", e))?;
    let stream = InMemoryRandomAccessStream::new().map_err(|e| werr("stream", e))?;
    p.RenderWithOptionsToStreamAsync(&stream, &opts)
        .and_then(|op| op.join())
        .map_err(|e| werr(&format!("render page {n}"), e))?;
    Ok(stream)
}

/// Page `n` as PNG bytes, long side `long_side` px (see `render::page_png`).
pub(crate) fn page_png(path: &Path, n: u32, long_side: u32) -> Result<Vec<u8>> {
    let doc = open(path)?;
    let stream = render_stream(&doc, n, long_side, true)?;
    let read = || -> windows::core::Result<Vec<u8>> {
        let len = stream.Size()? as u32;
        let input = stream.GetInputStreamAt(0)?;
        let reader = DataReader::CreateDataReader(&input)?;
        reader.LoadAsync(len)?.join()?;
        let mut buf = vec![0u8; len as usize];
        reader.ReadBytes(&mut buf)?;
        Ok(buf)
    };
    read().map_err(|e| werr("read PNG", e))
}

/// A page rendered for OCR (an image file in memory), to be decoded as bitmaps.
pub(crate) struct Rendered(InMemoryRandomAccessStream);

/// Page `n`, long side `long_side` px, rendered for [`Rendered::bitmap`].
pub(crate) fn render_for_ocr(doc: &PdfDocument, n: u32, long_side: u32) -> Result<Rendered> {
    render_stream(doc, n, long_side, false).map(Rendered)
}

impl Rendered {
    /// The page as a bitmap the OCR engine takes, turned clockwise by `quarter_turns`;
    /// `region` (no turn) crops it to `[left, top, right, bottom]` fractions of the page as
    /// shown.
    pub(crate) fn bitmap(&self, region: Option<[f64; 4]>, quarter_turns: u8) -> Result<SoftwareBitmap> {
        let decode = || -> windows::core::Result<SoftwareBitmap> {
            let dec = BitmapDecoder::CreateAsync(&self.0)?.join()?;
            let t = BitmapTransform::new()?;
            if let Some([l, top, r, b]) = region {
                let (w, h) = (f64::from(dec.PixelWidth()?), f64::from(dec.PixelHeight()?));
                let (x, y) = ((l * w).floor() as u32, (top * h).floor() as u32);
                let bounds = BitmapBounds {
                    X: x,
                    Y: y,
                    Width: (((r * w).ceil() as u32).saturating_sub(x)).max(1),
                    Height: (((b * h).ceil() as u32).saturating_sub(y)).max(1),
                };
                t.SetBounds(bounds)?;
            }
            t.SetRotation(match quarter_turns % 4 {
                1 => BitmapRotation::Clockwise90Degrees,
                2 => BitmapRotation::Clockwise180Degrees,
                3 => BitmapRotation::Clockwise270Degrees,
                _ => BitmapRotation::None,
            })?;
            // Bgra8 premultiplied: what the decoder gives from a rendered page and the OCR
            // engine takes (Gray8 is refused by the decoder).
            dec.GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &t,
                ExifOrientationMode::IgnoreExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()
        };
        decode().map_err(|e| werr("decode page", e))
    }
}

/// The recognizers of the installed languages of [`LANGUAGES`], in that order, with their
/// tags; the user's profile languages when none of them is installed.
pub(crate) fn engines() -> Result<Vec<(OcrEngine, String)>> {
    apartment();
    let mut out = Vec::new();
    for tag in LANGUAGES {
        let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) else { continue };
        if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false)
            && let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang)
        {
            out.push((e, tag.to_string()));
        }
    }
    if out.is_empty() {
        let e = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| Error::OcrUnavailable)?;
        let tag = e.RecognizerLanguage().and_then(|l| l.LanguageTag()).map(|t| t.to_string()).unwrap_or_default();
        out.push((e, tag));
    }
    Ok(out)
}

/// Whether an OCR language pack is installed.
pub(crate) fn available() -> bool {
    apartment();
    OcrEngine::AvailableRecognizerLanguages().and_then(|v| v.Size()).is_ok_and(|n| n > 0)
}

/// One recognizer's reading of an image.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reading {
    /// Lines in reading order, each with confidence 1 (the engine has none).
    pub lines: Vec<(String, f32)>,
    /// Area of the recognised words' boxes, in pixels.
    pub covered: f64,
}

impl Reading {
    /// The reading that covers the most, each later one in `readings` (a later language)
    /// discounted by [`COVER_MARGIN`] against the first.
    pub(crate) fn pick(readings: Vec<(usize, Reading)>) -> Reading {
        let score = |rank: usize, r: &Reading| r.covered / COVER_MARGIN.powi(rank.min(1) as i32);
        readings
            .into_iter()
            .fold(None::<(f64, Reading)>, |best, (rank, r)| {
                let s = score(rank, &r);
                match best {
                    Some((b, _)) if b >= s => best,
                    _ => Some((s, r)),
                }
            })
            .map(|(_, r)| r)
            .unwrap_or_default()
    }
}

/// Recognise `bmp`.
pub(crate) fn recognize(engine: &OcrEngine, bmp: &SoftwareBitmap) -> Result<Reading> {
    let run = || -> windows::core::Result<Reading> {
        let res = engine.RecognizeAsync(bmp)?.join()?;
        let mut out = Reading::default();
        for line in res.Lines()? {
            let mut words = Vec::new();
            for w in line.Words()? {
                let r = w.BoundingRect()?;
                out.covered += f64::from(r.Width.max(0.0)) * f64::from(r.Height.max(0.0));
                words.push(w.Text()?.to_string());
            }
            out.lines.push((join_words(&words), 1.0));
        }
        Ok(out)
    };
    run().map_err(|e| werr("Windows.Media.Ocr", e))
}

/// Join recognised words: a space between two words unless the end of one or the start of
/// the next is CJK (ideographs, kana, hangul, full-width punctuation), which the engine
/// splits per character although the text has no spaces there.
fn join_words(words: &[String]) -> String {
    let mut out = String::new();
    for w in words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()) {
        let glue = match (out.chars().next_back(), w.chars().next()) {
            (Some(a), Some(b)) => !(is_cjk(a) || is_cjk(b)),
            _ => false,
        };
        if glue {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// East Asian scripts written without spaces between words (Unicode blocks).
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FDF      // radicals
        | 0x3000..=0x303F    // CJK punctuation
        | 0x3040..=0x30FF    // kana
        | 0x3100..=0x312F    // bopomofo
        | 0x3190..=0x31FF
        | 0x3400..=0x4DBF    // extension A
        | 0x4E00..=0x9FFF    // unified ideographs
        | 0xAC00..=0xD7AF    // hangul
        | 0xF900..=0xFAFF    // compatibility ideographs
        | 0xFF00..=0xFFEF    // full-width forms
        | 0x20000..=0x3134F) // extensions B–G
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reading_covering_clearly_more_wins_and_a_tie_goes_to_the_first_language() {
        let r = |covered: f64, t: &str| Reading { lines: vec![(t.into(), 1.0)], covered };
        let text = |x: Reading| x.lines[0].0.clone();
        // An English page: both box the words; the Chinese reading is garbage.
        assert_eq!(text(Reading::pick(vec![(0, r(1000.0, "en")), (1, r(1200.0, "zh"))])), "en");
        // A Chinese page: the English recognizer boxes only the digits.
        assert_eq!(text(Reading::pick(vec![(0, r(150.0, "en")), (1, r(1100.0, "zh"))])), "zh");
        // A turned reading of the first language counts as the first language.
        assert_eq!(text(Reading::pick(vec![(0, r(10.0, "up")), (1, r(12.0, "up zh")), (0, r(900.0, "turned"))])), "turned");
        assert!(Reading::pick(vec![]).lines.is_empty());
    }

    #[test]
    fn words_join_without_spaces_inside_cjk() {
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(join_words(&w(&["Bone", "formation", "in"])), "Bone formation in");
        assert_eq!(join_words(&w(&["基", "于", "深", "度", "学", "习"])), "基于深度学习");
        assert_eq!(join_words(&w(&["冷", "冻", "电", "镜", "cryo-EM", "方", "法"])), "冷冻电镜cryo-EM方法");
        assert_eq!(join_words(&w(&["图", "1", "：", "结", "果"])), "图1：结果");
    }
}
