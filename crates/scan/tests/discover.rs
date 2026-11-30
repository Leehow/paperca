//! Integration test over a temp dir. Temp dirs live under /var/folders, which
//! the default rules exclude, but an explicit root inside it is allowed.

use paperca_scan::{ExcludeRules, discover, discover_with_stats, hash_file, hash_many};
use std::fs;

#[test]
fn walkdir_discovery_and_hashing() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    let w = |rel: &str, bytes: &[u8]| {
        let p = r.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
    };
    w("a.pdf", b"%PDF-one");
    w("sub/b.PDF", b"%PDF-one"); // duplicate content, upper-case extension
    w("sub/c.pdf", b"%PDF-two");
    w("node_modules/x/d.pdf", b"%PDF-skip");
    w("proj/.git/e.pdf", b"%PDF-skip");
    w("Foo.app/Contents/f.pdf", b"%PDF-skip");
    w("notes.txt", b"not a pdf");

    // A root that is a subdirectory of the temp dir and a dup of the parent root.
    let roots = vec![r.to_path_buf(), r.join("sub")];
    let d = discover_with_stats(&roots, &ExcludeRules::default()).unwrap();
    let mut names: Vec<String> = d
        .files
        .iter()
        .map(|f| {
            let rel = f.path.strip_prefix(r).unwrap();
            rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
        })
        .collect();
    names.sort();
    assert_eq!(names, vec!["a.pdf", "sub/b.PDF", "sub/c.pdf"]);
    assert!(d.pruned_dirs >= 3 || d.excluded_files >= 3);
    assert!(d.files.iter().all(|f| !f.dataless && f.size > 0 && f.inode > 0));

    let files = discover(&roots, &ExcludeRules::default()).unwrap();
    let paths: Vec<_> = files.iter().map(|f| f.path.clone()).collect();
    let hashes = hash_many(&paths, 2);
    let by: std::collections::HashMap<_, _> = paths
        .iter()
        .zip(hashes)
        .map(|(p, h)| (p.file_name().unwrap().to_string_lossy().into_owned(), h.unwrap()))
        .collect();
    assert_eq!(by["a.pdf"], by["b.PDF"]);
    assert_ne!(by["a.pdf"], by["c.pdf"]);
    assert_eq!(by["a.pdf"], hash_file(&r.join("a.pdf")).unwrap());
}
