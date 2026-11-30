//! A PDF page as a PNG picture (CoreGraphics on macOS, Windows.Data.Pdf on Windows), for
//! multimodal embeddings: figures, plots and
//! scanned pages carry meaning the text layer misses. Colour, upright as a viewer shows it,
//! on white.

#[cfg_attr(windows, allow(unused_imports))]
use crate::error::{Error, Result};
use std::path::Path;

/// Page `n` (1-based) of `path` as PNG bytes, long side `long_side` pixels.
#[cfg(target_os = "macos")]
pub fn page_png(path: &Path, n: u32, long_side: u32) -> Result<Vec<u8>> {
    use objc2::rc::autoreleasepool;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData, CGColorSpace, CGContext,
        CGDataProvider, CGImageAlphaInfo, CGInterpolationQuality, CGPDFBox, CGPDFDocument, CGPDFPage,
    };
    use std::ffi::CString;

    let cpath = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Error::Ocr("path contains a NUL byte".into()))?;
    autoreleasepool(|_| {
        // SAFETY: a valid NUL-terminated path.
        let provider = unsafe { CGDataProvider::with_filename(cpath.as_ptr()) }.ok_or_else(|| Error::Ocr("cannot open file".into()))?;
        let doc = CGPDFDocument::with_provider(Some(&provider)).ok_or_else(|| Error::NotAPdf("CoreGraphics".into()))?;
        if CGPDFDocument::is_encrypted(Some(&doc)) && !CGPDFDocument::is_unlocked(Some(&doc)) {
            return Err(Error::Encrypted);
        }
        let page = CGPDFDocument::page(Some(&doc), n as usize).ok_or_else(|| Error::Ocr(format!("no page {n}")))?;
        let crop = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let rot = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(360);
        let (w, h) = if rot % 180 == 90 { (crop.size.height, crop.size.width) } else { (crop.size.width, crop.size.height) };
        if !(w >= 1.0 && h >= 1.0) {
            return Err(Error::Ocr(format!("page {n} has an empty crop box")));
        }
        let scale = f64::from(long_side) / w.max(h);
        let (pw, ph) = (((w * scale).round() as usize).max(1), ((h * scale).round() as usize).max(1));
        let space = CGColorSpace::new_device_rgb().ok_or_else(|| Error::Ocr("no RGB color space".into()))?;
        // SAFETY: null data lets CoreGraphics allocate the buffer; 8 bpc RGBX.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), pw, ph, 8, 0, Some(&space), CGImageAlphaInfo::NoneSkipLast.0)
        }
        .ok_or_else(|| Error::Ocr(format!("cannot create a {pw}x{ph} bitmap")))?;
        let c = Some(&*ctx);
        CGContext::set_rgb_fill_color(c, 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(c, CGRect::new(CGPoint::ZERO, CGSize::new(pw as f64, ph as f64)));
        CGContext::set_interpolation_quality(c, CGInterpolationQuality::High);
        CGContext::scale_ctm(c, scale, scale);
        let t = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, CGRect::new(CGPoint::ZERO, CGSize::new(w, h)), 0, true);
        CGContext::concat_ctm(c, t);
        CGContext::clip_to_rect(c, crop);
        CGContext::draw_pdf_page(c, Some(&page));

        let stride = CGBitmapContextGetBytesPerRow(c);
        let data = CGBitmapContextGetData(c) as *const u8;
        if data.is_null() {
            return Err(Error::Ocr("bitmap has no data".into()));
        }
        // SAFETY: the context owns `stride * ph` bytes for as long as `ctx` lives (to the end
        // of this closure).
        let bytes = unsafe { std::slice::from_raw_parts(data, stride * ph) };
        let mut rgb = Vec::with_capacity(pw * ph * 3);
        for row in bytes.chunks_exact(stride) {
            for px in row[..pw * 4].chunks_exact(4) {
                rgb.extend_from_slice(&px[..3]);
            }
        }
        encode_png(&rgb, pw as u32, ph as u32)
    })
}

#[cfg(windows)]
pub fn page_png(path: &Path, n: u32, long_side: u32) -> Result<Vec<u8>> {
    let p = path.to_path_buf();
    crate::inspect::guarded(Some(crate::ocr::PAGE_TIMEOUT), move || crate::winrt::page_png(&p, n, long_side))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn page_png(_path: &Path, _n: u32, _long_side: u32) -> Result<Vec<u8>> {
    Err(Error::Ocr("page rendering is only available on macOS and Windows".into()))
}

/// [`page_png`] kept within `max_bytes`: when the picture is larger (a photographic page),
/// it is drawn again 20% smaller, down to `min_side` pixels (then returned as it is).
pub fn page_png_within(path: &Path, n: u32, long_side: u32, max_bytes: usize, min_side: u32) -> Result<Vec<u8>> {
    let mut side = long_side;
    loop {
        let png = page_png(path, n, side)?;
        if png.len() <= max_bytes || side <= min_side {
            return Ok(png);
        }
        side = (side * 4 / 5).max(min_side);
    }
}

#[cfg(target_os = "macos")]
fn encode_png(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Balanced);
        let mut wr = enc.write_header().map_err(|e| Error::Ocr(format!("png: {e}")))?;
        wr.write_image_data(rgb).map_err(|e| Error::Ocr(format!("png: {e}")))?;
    }
    Ok(out)
}
