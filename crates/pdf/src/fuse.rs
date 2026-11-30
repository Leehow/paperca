//! Merging OCR output with the text layer, page by page (DESIGN §7.3). Format measurement
//! only: which of two texts of the same page has more usable characters.

use crate::inspect::{PageText, PdfInfo, truncate_chars};
use crate::ocr::OcrPage;
use crate::quality::{TextQuality, measure};

/// [`TextQuality`] of one page's text.
pub fn page_quality(text: &str) -> TextQuality {
    measure(text, 1).0
}

fn chars(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// Lines printed on nearly every page of a document of three pages or more: a download stamp
/// ("Downloaded from … For personal use only.") or a running header. A scan whose text layer
/// holds only such a line has, in effect, no text.
fn repeated_lines(pages: &[PageText]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if pages.len() < 3 {
        return out;
    }
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for p in pages {
        let lines: std::collections::HashSet<String> = p.text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        for l in lines {
            *counts.entry(l).or_default() += 1;
        }
    }
    let need = (pages.len() * 4).div_ceil(5);
    for (l, n) in counts {
        if n >= need {
            out.insert(l);
        }
    }
    out
}

/// The page's text without the lines repeated on every page.
fn own_text(text: &str, repeated: &std::collections::HashSet<String>) -> String {
    text.lines().filter(|l| !repeated.contains(l.trim())).collect::<Vec<_>>().join("\n")
}

/// Pages worth OCR: pdf-inspector flagged the text layer, or it is empty (also when all it holds
/// is a line repeated on every page); with `include_poor`, also pages whose text layer is thin
/// or garbled.
pub fn ocr_candidates(pages: &[PageText], include_poor: bool) -> Vec<u32> {
    let repeated = repeated_lines(pages);
    pages
        .iter()
        .filter(|p| {
            p.needs_ocr
                || match page_quality(&own_text(&p.text, &repeated)) {
                    TextQuality::Empty => true,
                    TextQuality::Poor => include_poor,
                    TextQuality::Good => false,
                }
        })
        .map(|p| p.n)
        .collect()
}

/// Whether the OCR text should replace the text layer of the same page: OCR read something,
/// and the layer is flagged or empty, or OCR found clearly more text (half as much again).
pub fn prefer_ocr(layer: &PageText, ocr: &OcrPage) -> bool {
    let o = chars(&ocr.text);
    if o == 0 {
        return false;
    }
    let l = chars(&layer.text);
    layer.needs_ocr || page_quality(&layer.text) == TextQuality::Empty || o * 2 > l * 3
}

/// Rebuild `info.head_text` from the first pages, taking each page's OCR text where
/// [`prefer_ocr`] says so, and re-measure the text quality. `layer` holds the text layer of
/// the head pages; pages missing from `ocr` keep their layer text. Returns the 1-indexed
/// pages whose text came from OCR.
pub fn fuse_head(info: &mut PdfInfo, layer: &[PageText], ocr: &[OcrPage], head_chars: usize) -> Vec<u32> {
    let mut used = Vec::new();
    let mut head = String::new();
    for p in layer {
        let text = match ocr.iter().find(|o| o.n == p.n) {
            Some(o) if prefer_ocr(p, o) => {
                used.push(p.n);
                o.text.as_str()
            }
            _ => p.text.as_str(),
        };
        if !text.trim().is_empty() {
            if !head.is_empty() {
                head.push_str("\n\n");
            }
            head.push_str(text.trim_end());
        }
    }
    if used.is_empty() {
        return used;
    }
    let (q, s) = measure(&head, layer.len().max(1) as u32);
    truncate_chars(&mut head, head_chars);
    info.head_text = head;
    info.text_quality = q;
    info.quality_signals = s;
    used
}

#[cfg(test)]
mod stamp_tests {
    use super::*;

    fn page(n: u32, text: &str) -> PageText {
        PageText { n, text: text.into(), needs_ocr: false }
    }

    #[test]
    fn a_scan_with_only_a_download_stamp_needs_ocr() {
        let stamp = "Biotech Histochem Downloaded from informahealthcare.com by McMaster University on 11/06/14\nFor personal use only.";
        let scan: Vec<PageText> = (1..=5).map(|n| page(n, stamp)).collect();
        assert_eq!(ocr_candidates(&scan, false), [1, 2, 3, 4, 5]);
        let real: Vec<PageText> = (1..=5).map(|n| page(n, &format!("Running header\n{}", format!("page{n} words ").repeat(60)))).collect();
        assert!(ocr_candidates(&real, false).is_empty(), "a running header over real text is fine");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect::{DocInfo, PdfKind};
    use crate::quality::measure;

    fn layer(n: u32, text: &str, needs_ocr: bool) -> PageText {
        PageText { n, text: text.into(), needs_ocr }
    }

    fn ocr(n: u32, text: &str) -> OcrPage {
        OcrPage { n, text: text.into(), confidence: 0.9, lines: 1, ..Default::default() }
    }

    fn info(head: &str) -> PdfInfo {
        let (q, s) = measure(head, 2);
        PdfInfo {
            page_count: 8,
            kind: PdfKind::Mixed,
            pages_needing_ocr: vec![1, 2],
            info: DocInfo::default(),
            head_text: head.into(),
            text_quality: q,
            quality_signals: s,
        }
    }

    #[test]
    fn candidates() {
        let good = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        let pages = [layer(1, "", false), layer(2, &good, false), layer(3, "Figure 3. A short caption under a micrograph", false), layer(4, &good, true)];
        assert_eq!(ocr_candidates(&pages, false), vec![1, 4]);
        assert_eq!(ocr_candidates(&pages, true), vec![1, 3, 4]);
    }

    #[test]
    fn prefer() {
        let good = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        assert!(prefer_ocr(&layer(1, "", false), &ocr(1, "abc")));
        assert!(!prefer_ocr(&layer(1, "", false), &ocr(1, "  ")));
        assert!(prefer_ocr(&layer(1, &good, true), &ocr(1, "abc")));
        assert!(!prefer_ocr(&layer(1, &good, false), &ocr(1, &good)));
        assert!(prefer_ocr(&layer(1, "Downloaded from Wiley", false), &ocr(1, &good)));
    }

    #[test]
    fn fuse_replaces_scanned_pages_and_keeps_good_ones() {
        let good = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        let banner = "Downloaded from onlinelibrary.wiley.com";
        let mut i = info(banner);
        assert_ne!(i.text_quality, TextQuality::Good);
        let article = "Bone formation in experimental myositis ossificans. ".repeat(20);
        let used = fuse_head(
            &mut i,
            &[layer(1, banner, true), layer(2, &good, false)],
            &[ocr(1, &article), ocr(2, "ignored")],
            12_000,
        );
        assert_eq!(used, vec![1]);
        assert!(i.head_text.starts_with("Bone formation"));
        assert!(i.head_text.contains("quick brown fox"));
        assert!(!i.head_text.contains("ignored"));
        assert_eq!(i.text_quality, TextQuality::Good);
    }

    #[test]
    fn fuse_without_ocr_text_changes_nothing() {
        let mut i = info("");
        let used = fuse_head(&mut i, &[layer(1, "", true)], &[ocr(1, "")], 100);
        assert!(used.is_empty());
        assert_eq!(i.head_text, "");
        assert_eq!(i.text_quality, TextQuality::Empty);
    }
}
