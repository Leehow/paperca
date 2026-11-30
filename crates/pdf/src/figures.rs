//! Pictures out of a paper, to recognise it by (DESIGN §7.4): where the embedded bitmaps sit on
//! each page, which of them look like figures, and each one cropped from the rendered page
//! and shrunk to a thumbnail.
//!
//! Only geometry and sizes decide. A bitmap is a candidate when it is big enough in pixels
//! and on the page, not a sliver, not the whole page (a scan or a background), not in the
//! header or footer band, and not the same image on three or more pages (a journal logo).
//! The bitmaps are never decoded here: the placement is read from the content stream
//! (`cm` / `Do`, through form XObjects), and the picture is cut from the page as the system
//! renderer draws it, so every filter, mask and colour space works. Vector-only figures
//! have no bitmap to find and are not picked up.

use crate::error::{Error, Result};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// What to produce.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// At most this many pictures per paper.
    pub max: usize,
    /// Only the first this-many pages are looked at.
    pub scan_pages: u32,
    /// Long side of the larger thumbnail (detail view) and the smaller one (list rows).
    pub large_side: u32,
    pub small_side: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options { max: 6, scan_pages: 20, large_side: 640, small_side: 320 }
    }
}

/// One picture, as two JPEGs.
#[derive(Debug, Clone)]
pub struct Figure {
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub large: Vec<u8>,
    pub small_width: u32,
    pub small_height: u32,
    pub small: Vec<u8>,
}

/// An embedded bitmap on an upright page; `l, t, r, b` are fractions of the page's width and
/// height from its top left.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub page: u32,
    pub key: ObjectId,
    pub px_w: u32,
    pub px_h: u32,
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
    /// Page width / height as drawn.
    pub page_aspect: f32,
}

impl Placement {
    fn w(&self) -> f32 {
        self.r - self.l
    }
    fn h(&self) -> f32 {
        self.b - self.t
    }
    fn area(&self) -> f32 {
        self.w() * self.h()
    }
}

type Matrix = [f32; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` applied first, then `n` (row-vector convention of the PDF spec).
fn mul(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn num(o: &Object) -> Option<f32> {
    o.as_float().ok()
}

fn matrix_of(o: &Object) -> Option<Matrix> {
    let a = o.as_array().ok()?;
    if a.len() != 6 {
        return None;
    }
    let mut m = [0f32; 6];
    for (i, v) in a.iter().enumerate() {
        m[i] = num(v)?;
    }
    Some(m)
}

/// A page-tree attribute, inherited from the parents.
fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..24 {
        let d = doc.get_dictionary(id).ok()?;
        if let Ok(o) = d.get(key) {
            return doc.dereference(o).ok().map(|(_, o)| o);
        }
        id = d.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// Crop box (else media box) `[x0, y0, x1, y1]`, and the page's rotation in degrees.
fn page_box(doc: &Document, page: ObjectId) -> Option<([f32; 4], i32)> {
    let b = inherited(doc, page, b"CropBox").or_else(|| inherited(doc, page, b"MediaBox"))?;
    let a = b.as_array().ok()?;
    if a.len() != 4 {
        return None;
    }
    let v: Vec<f32> = a.iter().map(|o| doc.dereference(o).ok().and_then(|(_, o)| num(o))).collect::<Option<_>>()?;
    let (x0, x1) = (v[0].min(v[2]), v[0].max(v[2]));
    let (y0, y1) = (v[1].min(v[3]), v[1].max(v[3]));
    if !(x1 - x0 >= 1.0 && y1 - y0 >= 1.0) {
        return None;
    }
    let rot = inherited(doc, page, b"Rotate").and_then(|o| o.as_i64().ok()).unwrap_or(0).rem_euclid(360) as i32;
    Some(([x0, y0, x1, y1], rot))
}

fn page_resources(doc: &Document, page: ObjectId) -> Option<&Dictionary> {
    inherited(doc, page, b"Resources")?.as_dict().ok()
}

struct Raw {
    key: ObjectId,
    px_w: u32,
    px_h: u32,
    /// Bounding box in user space.
    bbox: [f32; 4],
}

struct Walker<'a> {
    doc: &'a Document,
    out: Vec<Raw>,
    budget: usize,
}

impl<'a> Walker<'a> {
    fn walk(&mut self, content: &[u8], res: Option<&'a Dictionary>, ctm0: Matrix, depth: u8) {
        let Ok(ops) = lopdf::content::Content::decode(content) else { return };
        let mut ctm = ctm0;
        let mut stack: Vec<Matrix> = Vec::new();
        for op in &ops.operations {
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            match op.operator.as_str() {
                "q" if stack.len() < 64 => stack.push(ctm),
                "Q" => {
                    if let Some(m) = stack.pop() {
                        ctm = m;
                    }
                }
                "cm" if op.operands.len() == 6 => {
                    if let Some(m) = op.operands.iter().map(num).collect::<Option<Vec<_>>>() {
                        ctm = mul(&[m[0], m[1], m[2], m[3], m[4], m[5]], &ctm);
                    }
                }
                "Do" => {
                    if let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                        self.paint(name, res, &ctm, depth);
                    }
                }
                _ => {}
            }
        }
    }

    fn paint(&mut self, name: &[u8], res: Option<&'a Dictionary>, ctm: &Matrix, depth: u8) {
        let doc = self.doc;
        let Some(xobjects) = res.and_then(|r| r.get(b"XObject").ok()).and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_dict().ok())
        else {
            return;
        };
        let Ok(entry) = xobjects.get(name) else { return };
        let Ok((Some(id), obj)) = doc.dereference(entry) else { return };
        let Ok(stream) = obj.as_stream() else { return };
        let subtype = stream.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()).unwrap_or(b"");
        match subtype {
            b"Image" => {
                let dim = |k: &[u8]| stream.dict.get(k).ok().and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_i64().ok());
                let (Some(w), Some(h)) = (dim(b"Width"), dim(b"Height")) else { return };
                let stencil = stream.dict.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()).unwrap_or(false);
                if stencil || w <= 0 || h <= 0 {
                    return;
                }
                let xs = [ctm[4], ctm[0] + ctm[4], ctm[2] + ctm[4], ctm[0] + ctm[2] + ctm[4]];
                let ys = [ctm[5], ctm[1] + ctm[5], ctm[3] + ctm[5], ctm[1] + ctm[3] + ctm[5]];
                let fold = |v: &[f32; 4], f: fn(f32, f32) -> f32| v.iter().copied().fold(v[0], f);
                self.out.push(Raw {
                    key: id,
                    px_w: w as u32,
                    px_h: h as u32,
                    bbox: [fold(&xs, f32::min), fold(&ys, f32::min), fold(&xs, f32::max), fold(&ys, f32::max)],
                });
            }
            b"Form" if depth < 4 => {
                let m = stream.dict.get(b"Matrix").ok().and_then(matrix_of).unwrap_or(IDENTITY);
                let inner = stream.dict.get(b"Resources").ok().and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_dict().ok()).or(res);
                if let Ok(content) = stream.decompressed_content() {
                    self.walk(&content, inner, mul(&m, ctm), depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Every embedded bitmap on the first `scan_pages` pages, placed on the upright page, plus the
/// document's page count.
pub fn placements(path: &Path, scan_pages: u32) -> Result<(Vec<Placement>, u32)> {
    let doc = Document::load(path).map_err(|e| Error::Malformed(e.to_string()))?;
    if doc.is_encrypted() {
        return Err(Error::Encrypted);
    }
    let pages = doc.get_pages();
    let total = pages.len() as u32;
    let mut out = Vec::new();
    for (&n, &id) in pages.iter().take(scan_pages as usize) {
        let Some(([x0, y0, x1, y1], rot)) = page_box(&doc, id) else { continue };
        let content = doc.get_page_content(id);
        let mut w = Walker { doc: &doc, out: Vec::new(), budget: 200_000 };
        w.walk(&content, page_resources(&doc, id), IDENTITY, 0);
        let (pw, ph) = (x1 - x0, y1 - y0);
        let aspect = if rot % 180 == 90 { ph / pw } else { pw / ph };
        for r in w.out {
            // unrotated normalised corners (a right, b down), clipped to the page
            let a0 = ((r.bbox[0] - x0) / pw).clamp(0.0, 1.0);
            let a1 = ((r.bbox[2] - x0) / pw).clamp(0.0, 1.0);
            let b0 = (1.0 - (r.bbox[3] - y0) / ph).clamp(0.0, 1.0);
            let b1 = (1.0 - (r.bbox[1] - y0) / ph).clamp(0.0, 1.0);
            // turn clockwise by `rot`
            let turn = |(a, b): (f32, f32)| match rot {
                90 => (1.0 - b, a),
                180 => (1.0 - a, 1.0 - b),
                270 => (b, 1.0 - a),
                _ => (a, b),
            };
            let (p, q) = (turn((a0, b0)), turn((a1, b1)));
            out.push(Placement {
                page: n,
                key: r.key,
                px_w: r.px_w,
                px_h: r.px_h,
                l: p.0.min(q.0),
                t: p.1.min(q.1),
                r: p.0.max(q.0),
                b: p.1.max(q.1),
                page_aspect: aspect,
            });
        }
    }
    Ok((out, total))
}

/// Smallest bitmap that can be a figure, in pixels.
const MIN_SIDE_PX: u32 = 80;
const MIN_AREA_PX: u32 = 24_000;
/// Smallest it may be on the page: share of the page's area, and of its width and height.
const MIN_PAGE_AREA: f32 = 0.02;
const MIN_PAGE_SIDE: f32 = 0.06;
/// Longer side over shorter, as drawn.
const MAX_ASPECT: f32 = 5.0;
/// Bigger than this share of the page is a scan or a background.
const MAX_PAGE_AREA: f32 = 0.85;
/// Entirely inside the top or bottom band of this height: running head or foot.
const BAND: f32 = 0.09;
/// The same bitmap on this many pages is a logo or an ornament.
const REPEATED_ON_PAGES: usize = 3;

/// Which placements look like figures, at most `max`, in reading order. Earlier pages and
/// bigger pictures win.
pub fn select(all: Vec<Placement>, max: usize) -> Vec<Placement> {
    let mut pages_of: HashMap<ObjectId, HashSet<u32>> = HashMap::new();
    for p in &all {
        pages_of.entry(p.key).or_default().insert(p.page);
    }
    let mut v: Vec<Placement> = all
        .into_iter()
        .filter(|p| {
            let (w, h) = (p.w(), p.h());
            let aspect = (w * p.page_aspect).max(h) / (w * p.page_aspect).min(h).max(1e-6);
            p.px_w.min(p.px_h) >= MIN_SIDE_PX
                && p.px_w * p.px_h >= MIN_AREA_PX
                && p.area() >= MIN_PAGE_AREA
                && w.min(h) >= MIN_PAGE_SIDE
                && aspect <= MAX_ASPECT
                && p.area() <= MAX_PAGE_AREA
                && !(p.b <= BAND || p.t >= 1.0 - BAND)
                && pages_of[&p.key].len() < REPEATED_ON_PAGES
        })
        .collect();
    let score = |p: &Placement| p.area() / (1.0 + 0.15 * (p.page.saturating_sub(1)) as f32);
    v.sort_by(|a, b| score(b).total_cmp(&score(a)));
    let mut kept: Vec<Placement> = Vec::new();
    for p in v {
        let overlaps = kept.iter().any(|k| {
            if k.page != p.page {
                return false;
            }
            let (iw, ih) = (p.r.min(k.r) - p.l.max(k.l), p.b.min(k.b) - p.t.max(k.t));
            iw > 0.0 && ih > 0.0 && iw * ih > 0.8 * p.area()
        });
        if !overlaps {
            kept.push(p);
        }
        if kept.len() == max {
            break;
        }
    }
    kept.sort_by(|a, b| a.page.cmp(&b.page).then(a.t.total_cmp(&b.t)).then(a.l.total_cmp(&b.l)));
    kept
}

/// An RGB raster.
struct Rgb {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

fn decode_png(bytes: &[u8]) -> Result<Rgb> {
    let bad = |e: png::DecodingError| Error::Malformed(format!("png: {e}"));
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().map_err(bad)?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(|| Error::Malformed("png: too large".into()))?];
    let info = reader.next_frame(&mut buf).map_err(bad)?;
    let (w, h) = (info.width, info.height);
    let src = &buf[..info.buffer_size()];
    let px = match info.color_type {
        png::ColorType::Rgb => src.to_vec(),
        png::ColorType::Rgba => src.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g]).collect(),
        png::ColorType::GrayscaleAlpha => src.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0]]).collect(),
        png::ColorType::Indexed => return Err(Error::Malformed("png: indexed output".into())),
    };
    Ok(Rgb { w, h, px })
}

impl Rgb {
    fn crop(&self, l: u32, t: u32, r: u32, b: u32) -> Rgb {
        let (w, h) = (r - l, b - t);
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        for y in t..b {
            let o = ((y * self.w + l) * 3) as usize;
            px.extend_from_slice(&self.px[o..o + (w * 3) as usize]);
        }
        Rgb { w, h, px }
    }

    /// Area average down to a long side of `side` (never enlarged).
    fn fit(&self, side: u32) -> Rgb {
        let long = self.w.max(self.h);
        if long <= side {
            return Rgb { w: self.w, h: self.h, px: self.px.clone() };
        }
        let f = side as f32 / long as f32;
        let (w, h) = (((self.w as f32 * f).round() as u32).max(1), ((self.h as f32 * f).round() as u32).max(1));
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            let (y0, y1) = (y * self.h / h, ((y + 1) * self.h).div_ceil(h).max(y * self.h / h + 1).min(self.h));
            for x in 0..w {
                let (x0, x1) = (x * self.w / w, ((x + 1) * self.w).div_ceil(w).max(x * self.w / w + 1).min(self.w));
                let mut s = [0u32; 3];
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let o = ((yy * self.w + xx) * 3) as usize;
                        s[0] += u32::from(self.px[o]);
                        s[1] += u32::from(self.px[o + 1]);
                        s[2] += u32::from(self.px[o + 2]);
                    }
                }
                let n = (y1 - y0) * (x1 - x0);
                px.extend(s.iter().map(|&v| (v / n) as u8));
            }
        }
        Rgb { w, h, px }
    }

    /// Whether the picture has next to no contrast (blank page, failed drawing).
    fn is_flat(&self) -> bool {
        let n = (self.w * self.h) as f64;
        let (mut s, mut s2) = (0f64, 0f64);
        for p in self.px.chunks_exact(3) {
            let l = 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
            s += l;
            s2 += l * l;
        }
        (s2 / n - (s / n) * (s / n)).max(0.0).sqrt() < 4.0
    }
}

/// The figures of the paper at `path`, thumbnails ready. Err when the file cannot be read or
/// drawn; Ok(empty) when it has no picture that qualifies.
pub fn extract(path: &Path, opts: &Options) -> Result<Vec<Figure>> {
    let (all, _) = placements(path, opts.scan_pages)?;
    let picked = select(all, opts.max);
    let mut out = Vec::new();
    let mut page_img: Option<(u32, Rgb)> = None;
    for p in &picked {
        if page_img.as_ref().map(|(n, _)| *n) != Some(p.page) {
            // draw the page so that its biggest wanted picture comes out near the large size
            let big = picked.iter().filter(|q| q.page == p.page).map(|q| q.w().max(q.h())).fold(0.0f32, f32::max);
            let long = ((opts.large_side as f32 * 1.3) / big).ceil().clamp(900.0, 3200.0) as u32;
            page_img = Some((p.page, decode_png(&crate::render::page_png(path, p.page, long)?)?));
        }
        let page = &page_img.as_ref().unwrap().1;
        let px = |f: f32, len: u32| ((f * len as f32).round() as i64).clamp(0, i64::from(len)) as u32;
        let (l, t, r, b) = (px(p.l, page.w), px(p.t, page.h), px(p.r, page.w), px(p.b, page.h));
        if r <= l + 8 || b <= t + 8 {
            continue;
        }
        let crop = page.crop(l, t, r, b);
        if crop.is_flat() {
            continue;
        }
        let (large, small) = (crop.fit(opts.large_side), crop.fit(opts.small_side));
        out.push(Figure {
            page: p.page,
            width: large.w,
            height: large.h,
            large: crate::jpeg::encode_rgb(&large.px, large.w, large.h, 82),
            small_width: small.w,
            small_height: small.h,
            small: crate::jpeg::encode_rgb(&small.px, small.w, small.h, 78),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pl(page: u32, key: u32, px: (u32, u32), r: [f32; 4]) -> Placement {
        Placement { page, key: (key, 0), px_w: px.0, px_h: px.1, l: r[0], t: r[1], r: r[2], b: r[3], page_aspect: 0.77 }
    }

    #[test]
    fn matrices_compose_in_pdf_order() {
        // scale by 2, then move by (10, 0): a point at 1 ends at 12
        let m = mul(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0], &[1.0, 0.0, 0.0, 1.0, 10.0, 0.0]);
        assert_eq!(m, [2.0, 0.0, 0.0, 2.0, 10.0, 0.0]);
    }

    #[test]
    fn keeps_figures_and_drops_the_rest() {
        let figure = pl(2, 1, (800, 500), [0.1, 0.3, 0.9, 0.6]);
        let all = vec![
            figure.clone(),
            pl(1, 2, (40, 40), [0.1, 0.3, 0.3, 0.4]),                 // tiny in pixels
            pl(1, 3, (900, 100), [0.1, 0.2, 0.9, 0.22]),              // sliver
            pl(1, 4, (2000, 3000), [0.0, 0.0, 1.0, 1.0]),             // whole page
            pl(1, 5, (400, 120), [0.05, 0.01, 0.35, 0.07]),           // header logo
            pl(1, 6, (400, 120), [0.05, 0.93, 0.35, 0.98]),           // footer mark
            pl(1, 7, (300, 300), [0.1, 0.1, 0.12, 0.12]),             // tiny on the page
            pl(1, 8, (300, 300), [0.8, 0.5, 0.95, 0.6]),              // repeated logo, p1
            pl(2, 8, (300, 300), [0.8, 0.5, 0.95, 0.6]),
            pl(3, 8, (300, 300), [0.8, 0.5, 0.95, 0.6]),
        ];
        assert_eq!(select(all, 6), vec![figure]);
    }

    #[test]
    fn prefers_early_big_pictures_and_reads_in_order() {
        let mut all = Vec::new();
        for i in 0..8u32 {
            all.push(pl(i + 1, 10 + i, (600, 400), [0.1, 0.2, 0.9, 0.5]));
        }
        all.push(pl(30, 99, (600, 400), [0.05, 0.1, 0.95, 0.9])); // biggest, but late
        let got = select(all, 3);
        assert_eq!(got.iter().map(|p| p.page).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn drops_a_picture_inside_a_bigger_one() {
        let big = pl(1, 1, (800, 600), [0.1, 0.2, 0.9, 0.7]);
        let inner = pl(1, 2, (300, 300), [0.2, 0.3, 0.5, 0.5]);
        assert_eq!(select(vec![inner, big.clone()], 6), vec![big]);
    }

    #[test]
    fn resizes_by_area_and_never_enlarges() {
        let img = Rgb { w: 8, h: 4, px: (0..8 * 4).flat_map(|i| if i % 8 < 4 { [0, 0, 0] } else { [200, 200, 200] }).collect() };
        let s = img.fit(4);
        assert_eq!((s.w, s.h), (4, 2));
        assert_eq!(&s.px[..3], &[0, 0, 0]);
        assert_eq!(&s.px[s.px.len() - 3..], &[200, 200, 200]);
        assert_eq!(img.fit(100).w, 8);
        assert!(Rgb { w: 2, h: 2, px: vec![255; 12] }.is_flat());
        assert!(!img.is_flat());
    }
}
