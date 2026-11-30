//! T1 OCR against generated PDFs (macOS: real Vision; Windows: Windows.Media.Ocr), plus an opt-in run on the user's
//! scanned examples.
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_pdf::*;
use std::path::PathBuf;

/// One page with big Helvetica lines; `rotate` is the page's /Rotate.
fn make_pdf(lines: &[&str], rotate: i64) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let resources_id = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
    let mut ops = vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 28.into()])];
    ops.push(Operation::new("Td", vec![60.into(), 700.into()]));
    for l in lines {
        ops.push(Operation::new("Tj", vec![Object::string_literal(*l)]));
        ops.push(Operation::new("Td", vec![0.into(), (-40).into()]));
    }
    ops.push(Operation::new("ET", vec![]));
    let cid = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
    let pid = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Rotate" => rotate,
        "Resources" => resources_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![pid.into()], "Count" => 1 }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn tmp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperca-ocr-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

const LINES: [&str; 3] = ["Bone formation in experimental", "myositis ossificans", "Light and electron microscopy"];

#[test]
fn availability_matches_platform() {
    // Windows: true when an OCR language pack is installed.
    if !cfg!(windows) {
        assert_eq!(ocr_available(), cfg!(target_os = "macos"));
    }
    if !ocr_available() {
        assert!(matches!(ocr_pages(&tmp("u.pdf", &make_pdf(&LINES, 0)), &[1]), Err(Error::OcrUnavailable)));
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn reads_rendered_text_upright_and_rotated() {
    // Windows.Media.Ocr reads upside-down text as garbage and gives no confidence to tell,
    // so a page turned half way is not corrected there (a known gap).
    let rotations: &[i64] = if cfg!(windows) { &[0, 90, 270] } else { &[0, 90, 180, 270] };
    for &rot in rotations {
        let p = tmp(&format!("r{rot}.pdf"), &make_pdf(&LINES, rot));
        let res = ocr_pages(&p, &[1, 2]).unwrap();
        // Page 2 does not exist: left out.
        assert_eq!(res.len(), 1, "rotate {rot}");
        let page = &res[0];
        assert_eq!(page.n, 1);
        assert!(page.error.is_none(), "rotate {rot}: {:?}", page.error);
        let lower = page.text.to_lowercase();
        assert!(lower.contains("myositis ossificans"), "rotate {rot}: {:?}", page.text);
        assert!(lower.find("bone formation").unwrap() < lower.find("light and electron").unwrap());
        assert!(page.confidence > 0.3 && page.lines >= 3, "rotate {rot}: {page:?}");
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn blank_page_reads_nothing_and_bad_file_fails() {
    let p = tmp("blank.pdf", &make_pdf(&[], 0));
    let res = ocr_pages(&p, &[1]).unwrap();
    assert_eq!(res[0].text, "");
    assert_eq!(res[0].lines, 0);
    let bad = tmp("bad.pdf", b"not a pdf at all");
    assert!(ocr_pages(&bad, &[1]).is_err());
    assert!(ocr_pages(&std::env::temp_dir().join("paperca-no-such-file.pdf"), &[1]).is_err());
}

#[test]
fn page_text_flags_pages_for_ocr() {
    let p = tmp("flags.pdf", &make_pdf(&[], 0));
    let pages = extract_some_pages(&p, Some(&[1]), None).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(ocr_candidates(&pages, false), vec![1]);
}

#[test]
#[ignore = "requires named scanned examples in PAPERCA_TEST_PDF_DIR"]
fn user_scans() {
    let dir = PathBuf::from(std::env::var_os("PAPERCA_TEST_PDF_DIR").expect("set PAPERCA_TEST_PDF_DIR"));
    for name in [
        "APMIS - July 1988 - Aho - Bone formation in e1.pdf",
        "White-1979-A chemical mechanism for tissue sta.pdf",
        "biophysj00039-0484.pdf",
        "debruijn1975.pdf",
    ] {
        let t = std::time::Instant::now();
        let res = ocr_pages(&dir.join(name), &[1, 2]).unwrap();
        let secs = t.elapsed().as_secs_f64() / res.len().max(1) as f64;
        let first: String = res[0].text.lines().take(6).collect::<Vec<_>>().join(" | ");
        println!("{name}: {secs:.2} s/page, conf {:.2}\n  {first}", res[0].confidence);
        assert!(res[0].text.chars().count() > 500);
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn renders_a_page_within_the_size_bound() {
    let p = tmp("render.pdf", &make_pdf(&LINES, 0));
    let png = page_png(&p, 1, 1600).unwrap();
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    // 612 x 792 pt: the long side is the height.
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!(h, 1600);
    // A bound the page cannot meet shrinks it down to the floor and stops there.
    let small = page_png_within(&p, 1, 1600, 1, 800).unwrap();
    assert_eq!(u32::from_be_bytes(small[20..24].try_into().unwrap()), 800);
    assert_eq!(page_png_within(&p, 1, 1600, 10_000_000, 800).unwrap(), png);
    assert!(page_png(&p, 2, 1600).is_err(), "no such page");
}
