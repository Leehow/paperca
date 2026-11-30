use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_pdf::*;
use std::path::{Path, PathBuf};

/// Build a small text PDF, one entry of `pages` per page, one line per string.
fn make_pdf(pages: &[Vec<&str>], info_title: Option<&str>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
    let mut kids = Vec::new();
    for lines in pages {
        let mut ops = vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 11.into()])];
        let mut y = 750;
        for l in lines {
            ops.push(Operation::new("Td", vec![(if y == 750 { 50 } else { 0 }).into(), (if y == 750 { 750 } else { -16 }).into()]));
            ops.push(Operation::new("Tj", vec![Object::string_literal(*l)]));
            y -= 16;
        }
        ops.push(Operation::new("ET", vec![]));
        let content = Content { operations: ops };
        let cid = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
        });
        kids.push(pid.into());
    }
    let n = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => n }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    if let Some(t) = info_title {
        let info = doc.add_object(dictionary! { "Title" => Object::string_literal(t) });
        doc.trailer.set("Info", info);
    }
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn tmp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperca-pdf-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

const BODY: &str = "We study the effect of temperature on protein folding kinetics in a minimal model system.";

#[test]
fn text_pdf_roundtrip() {
    let pdf = make_pdf(
        &[
            vec!["A Study of Folding", BODY, BODY, BODY, "https://doi.org/10.1038/nature05994", BODY, BODY],
            vec![BODY, BODY, BODY, BODY, "References", "[1] Smith 10.2222/ref.paper2"],
            vec!["page three text that is outside the head window", BODY],
        ],
        Some("A Study of Folding"),
    );
    let p = tmp("text.pdf", &pdf);
    let info = inspect(&p, &InspectOptions::default()).unwrap();
    assert_eq!(info.page_count, 3);
    assert_eq!(info.kind, PdfKind::TextBased);
    assert_eq!(info.info.title.as_deref(), Some("A Study of Folding"));
    assert!(info.head_text.contains("protein folding"));
    assert!(!info.head_text.contains("page three"), "head limited to 2 pages");
    assert!(info.head_text.chars().count() <= 12_000);
    let ids = info.identifiers(None, "paper.pdf");
    assert_eq!(ids.dois[0].0, "10.1038/nature05994");
    assert_eq!(ids.dois[1].0, "10.2222/ref.paper2");

    let pages = extract_pages(&p).unwrap();
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[2].n, 3);
    assert!(pages[2].text.contains("page three"));
}

#[test]
fn head_cap_applies() {
    let long: Vec<&str> = (0..40).map(|_| BODY).collect();
    let pdf = make_pdf(&[long.clone(), long], None);
    let p = tmp("long.pdf", &pdf);
    let opts = InspectOptions { head_chars: 500, ..Default::default() };
    let info = inspect(&p, &opts).unwrap();
    assert_eq!(info.head_text.chars().count(), 500);
}

#[test]
fn blank_page_is_empty_quality() {
    let pdf = make_pdf(&[vec![]], None);
    let info = inspect(&tmp("blank.pdf", &pdf), &InspectOptions::default()).unwrap();
    assert_eq!(info.text_quality, TextQuality::Empty);
}

#[test]
fn malformed_inputs_do_not_panic() {
    let o = InspectOptions::default();
    assert!(matches!(inspect(&tmp("t.pdf", b"hello, not a pdf"), &o), Err(Error::NotAPdf(_))));
    assert!(matches!(inspect(Path::new("/nonexistent/x.pdf"), &o), Err(Error::Io(_))));
    let good = make_pdf(&[vec![BODY]], None);
    // Truncations and byte corruption: any Result is fine, a panic or hang is not.
    for cut in [10, 100, good.len() / 2, good.len() - 20] {
        let _ = inspect(&tmp("cut.pdf", &good[..cut]), &o);
        let _ = extract_pages(&tmp("cut.pdf", &good[..cut]));
    }
    let mut bad = good.clone();
    for i in (50..bad.len()).step_by(37) {
        bad[i] = bad[i].wrapping_add(113);
    }
    let _ = inspect(&tmp("bad.pdf", &bad), &o);
    let _ = extract_pages(&tmp("bad.pdf", &bad));
    let _ = inspect(&tmp("hdr.pdf", b"%PDF-1.7\n"), &o);
}

#[test]
fn timeout_is_typed() {
    let pdf = make_pdf(&[vec![BODY]], None);
    let opts = InspectOptions { timeout: Some(std::time::Duration::ZERO), ..Default::default() };
    // A zero timeout cannot be met by a spawned worker.
    assert!(matches!(inspect(&tmp("to.pdf", &pdf), &opts), Err(Error::Timeout(_))));
}

fn sample_pdfs(n: usize) -> Vec<PathBuf> {
    let dir = Path::new(&std::env::var("HOME").unwrap()).join("Downloads");
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().take(n).map(|x| x.1).collect()
}

#[test]
#[ignore = "reads ~/Downloads; run with --ignored --nocapture"]
fn downloads_sample() {
    for p in sample_pdfs(10) {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let t = std::time::Instant::now();
        match inspect(&p, &InspectOptions::default()) {
            Ok(i) => {
                let ids = i.identifiers(None, &name);
                let snippet: String = i.head_text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(150).collect();
                println!(
                    "FILE {name}\n  pages={} kind={:?} quality={:?} (cpp={:.0} letter={:.2}) ocr_pages={} {}ms\n  title={:?}\n  text={snippet:?}\n  ids={:?} {:?} {:?} {:?}",
                    i.page_count, i.kind, i.text_quality, i.quality_signals.chars_per_page, i.quality_signals.letter_frac,
                    i.pages_needing_ocr.len(), t.elapsed().as_millis(), i.info.title,
                    ids.dois, ids.arxiv, ids.pmid, ids.pmcid
                );
            }
            Err(e) => println!("FILE {name}\n  ERROR {e}"),
        }
    }
}
