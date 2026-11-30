//! Streaming SHA-256 (DESIGN §6.2). Never reads iCloud placeholders.

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const DEFAULT_HASH_THREADS: usize = 3;
const BUF: usize = 1 << 20;

/// SHA-256 of the file as lowercase hex. Refuses dataless (iCloud) files
/// before opening them, because reading would trigger a download.
pub fn hash_file(path: &Path) -> Result<String> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if crate::is_dataless(&meta) {
        bail!("refusing to read iCloud placeholder (dataless): {}", path.display());
    }
    let mut f = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; BUF];
    loop {
        let n = f.read(&mut buf).with_context(|| format!("read {}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

/// Hash many files on a small rayon pool (disk-bound; default 3). Results are
/// in input order; one failure never aborts the rest.
pub fn hash_many(paths: &[PathBuf], threads: usize) -> Vec<Result<String>> {
    let threads = if threads == 0 { DEFAULT_HASH_THREADS } else { threads };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(|| paths.par_iter().map(|p| hash_file(p)).collect()),
        Err(_) => paths.iter().map(|p| hash_file(p)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        let d = tempfile::tempdir().unwrap();
        let e = d.path().join("empty.pdf");
        std::fs::write(&e, b"").unwrap();
        assert_eq!(
            hash_file(&e).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let a = d.path().join("abc.pdf");
        std::fs::write(&a, b"abc").unwrap();
        assert_eq!(
            hash_file(&a).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn multi_buffer_file_matches_single_shot() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big.pdf");
        let data: Vec<u8> = (0..(BUF * 2 + 123)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        assert_eq!(hash_file(&p).unwrap(), hex(&Sha256::digest(&data)));
    }

    #[test]
    fn hash_many_keeps_going_on_errors() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.pdf");
        std::fs::write(&a, b"abc").unwrap();
        let missing = d.path().join("nope.pdf");
        let r = hash_many(&[a.clone(), missing, a], 2);
        assert_eq!(r.len(), 3);
        assert!(r[0].is_ok() && r[1].is_err() && r[2].is_ok());
    }
}
