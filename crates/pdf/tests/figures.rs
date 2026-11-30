//! Figure extraction on a generated PDF: a figure drawn straight on the page, one inside a
//! form XObject, a header logo and a tiny icon that must be left out.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_pdf::figures::{Options, extract, placements, select};
use std::path::Path;

fn picture(w: i64, h: i64, seed: u8) -> Stream {
    let mut px = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let on = (x / 20 + y / 20) % 2 == 0;
            px.extend_from_slice(&[if on { 220 } else { 30 }, (x * 255 / w) as u8, seed.wrapping_add((y * 255 / h) as u8)]);
        }
    }
    Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 },
        px,
    )
}

/// One page (`rotate` degrees) with the four pictures.
fn make_pdf(path: &Path, rotate: i64) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let fig = doc.add_object(picture(300, 200, 0));
    let logo = doc.add_object(picture(200, 60, 90));
    let icon = doc.add_object(picture(24, 24, 40));
    let inner = doc.add_object(picture(240, 240, 150));
    let form = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "In" => inner } },
        },
        b"q 1 0 0 1 0 0 cm /In Do Q".to_vec(),
    ));
    let res = doc.add_object(dictionary! { "XObject" => dictionary! { "Fig" => fig, "Logo" => logo, "Icon" => icon, "Form" => form } });
    let place = |name: &str, w: i64, h: i64, x: i64, y: i64| {
        vec![
            Operation::new("q", vec![]),
            Operation::new("cm", vec![w.into(), 0.into(), 0.into(), h.into(), x.into(), y.into()]),
            Operation::new("Do", vec![Object::Name(name.as_bytes().to_vec())]),
            Operation::new("Q", vec![]),
        ]
    };
    let mut ops = Vec::new();
    ops.extend(place("Fig", 400, 267, 100, 450)); // the figure, upper half
    ops.extend(place("Logo", 120, 36, 40, 745)); // header band
    ops.extend(place("Icon", 24, 24, 300, 300)); // small icon
    ops.extend(place("Form", 200, 200, 100, 150)); // an image in a form
    let cid = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => cid, "Resources" => res, "Rotate" => rotate,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    doc.save(path).unwrap();
}

#[test]
fn finds_bitmaps_and_picks_the_figures() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("a.pdf");
    make_pdf(&f, 0);
    let (all, pages) = placements(&f, 20).unwrap();
    assert_eq!((all.len(), pages), (4, 1));
    let fig = all.iter().find(|p| p.px_w == 300).unwrap();
    // 400 x 267 pt at (100, 450) on a 612 x 792 page
    assert!((fig.l - 100.0 / 612.0).abs() < 1e-3 && (fig.r - 500.0 / 612.0).abs() < 1e-3);
    assert!((fig.t - (1.0 - 717.0 / 792.0)).abs() < 1e-3);
    let picked = select(all, 6);
    assert_eq!(picked.iter().map(|p| p.px_w).collect::<Vec<_>>(), vec![300, 240]);
}

#[test]
fn placement_follows_page_rotation() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("r.pdf");
    make_pdf(&f, 90);
    let (all, _) = placements(&f, 20).unwrap();
    let fig = all.iter().find(|p| p.px_w == 300).unwrap();
    // turned clockwise a quarter: the page is now wider than tall and the figure sits on the right
    assert!(fig.page_aspect > 1.0);
    assert!(fig.l > 0.5 && fig.w_frac() > fig.h_frac() * 0.5);
}

trait Frac {
    fn w_frac(&self) -> f32;
    fn h_frac(&self) -> f32;
}
impl Frac for paperca_pdf::figures::Placement {
    fn w_frac(&self) -> f32 {
        self.r - self.l
    }
    fn h_frac(&self) -> f32 {
        self.b - self.t
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn cuts_thumbnails_from_the_rendered_page() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("a.pdf");
    make_pdf(&f, 0);
    let figs = extract(&f, &Options::default()).unwrap();
    assert_eq!(figs.len(), 2);
    for g in &figs {
        assert_eq!(&g.large[..2], &[0xff, 0xd8]);
        assert_eq!(&g.small[..2], &[0xff, 0xd8]);
        assert!(g.width.max(g.height) <= 640 && g.small_width.max(g.small_height) <= 320);
    }
    // the first is the 3:2 figure, the second the square
    assert!(figs[0].width > figs[0].height);
    assert!(figs[1].width.abs_diff(figs[1].height) <= 2);
    if let Ok(out) = std::env::var("PAPERCA_FIG_OUT") {
        for (i, g) in figs.iter().enumerate() {
            std::fs::write(Path::new(&out).join(format!("{i}.jpg")), &g.large).unwrap();
            std::fs::write(Path::new(&out).join(format!("{i}.s.jpg")), &g.small).unwrap();
        }
    }
}

#[test]
fn a_file_that_is_not_a_pdf_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.pdf");
    std::fs::write(&f, b"hello").unwrap();
    assert!(extract(&f, &Options::default()).is_err());
}
