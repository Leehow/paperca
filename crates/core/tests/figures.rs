//! Paper pictures end to end over a temp data directory: a PDF with one figure is opened
//! (extracted), shows up under its work, survives its file going offline, and is removed only
//! when the library no longer has any record of the blob.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use paperca_core::figures::is_sha;
use paperca_core::{Library, RunOptions};
use paperca_store::{Store, WorkMeta};

fn pdf_with_figure() -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let (w, h) = (300i64, 200i64);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| [((i % w) * 255 / w) as u8, ((i / w) * 255 / h) as u8, if (i % w / 25 + i / w / 25) % 2 == 0 { 255 } else { 0 }])
        .collect();
    let img = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 },
        px,
    ));
    let res = doc.add_object(dictionary! { "XObject" => dictionary! { "Fig" => img } });
    let ops = vec![
        Operation::new("q", vec![]),
        Operation::new("cm", vec![400.into(), 0.into(), 0.into(), 267.into(), 100.into(), 400.into()]),
        Operation::new("Do", vec![Object::Name(b"Fig".to_vec())]),
        Operation::new("Q", vec![]),
    ];
    let cid = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
    let pid = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => cid, "Resources" => res,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![pid.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

#[cfg(any(target_os = "macos", windows))]
#[tokio::test]
async fn pictures_follow_the_paper_and_orphans_are_cleaned() {
    use paperca_core::figures::Ensured;
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let file = docs.join("p.pdf");
    std::fs::write(&file, pdf_with_figure()).unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let lib = Library::new(Store::open(data.join("paperca.db")).unwrap(), data.clone());
    lib.run_pipeline(RunOptions { scan_roots: vec![docs.clone()], ..Default::default() }, |_| {}, || {}).await.unwrap();
    let sha = lib.store().files().by_path(file.to_str().unwrap()).unwrap().unwrap().blob_sha.unwrap();
    assert!(is_sha(&sha));
    let work = lib.store().works().upsert_resolved(&WorkMeta { title: Some("A figure paper".into()), ..Default::default() }, &[]).unwrap();
    lib.store().works().link_blob(&sha, work, None).unwrap();

    // nothing before the paper is opened
    assert!(lib.figure_overview().unwrap().is_empty());

    assert_eq!(lib.extract_figures(&sha).unwrap(), Ensured::Made(1));
    assert_eq!(lib.extract_figures(&sha).unwrap(), Ensured::Cached(1));
    let ov = lib.figure_overview().unwrap();
    assert_eq!((ov.len(), ov[0].work_id, ov[0].sha256.as_str(), ov[0].figures.len()), (1, work, sha.as_str(), 1));
    assert_eq!(&lib.figure_bytes(&sha, 1, true).unwrap()[..2], &[0xff, 0xd8]);
    assert!(lib.figures_size() > 0);

    // the file going offline does not make it an orphan; a hash with no record does
    std::fs::remove_file(&file).unwrap();
    let stray = lib.figures_dir().join("9".repeat(64));
    std::fs::create_dir_all(&stray).unwrap();
    assert_eq!(lib.prune_figures().unwrap(), 1);
    assert!(!stray.exists() && lib.figures_dir().join(&sha).is_dir());
    assert_eq!(lib.prune_figures().unwrap(), 0);
}
