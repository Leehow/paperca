//! `cargo run --release -p paperca-pdf --example bench -- <file-or-dir>...`
//! Times `inspect()` on every PDF found (read-only) and prints mean/p95.
use paperca_pdf::{InspectOptions, inspect};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn collect(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                collect(&e.path(), out);
            }
        }
    } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")) {
        out.push(p.to_path_buf());
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let limit: usize = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
    let mut files = Vec::new();
    for a in &args {
        collect(Path::new(a), &mut files);
    }
    files.sort();
    // Deterministic spread over the list rather than the first N.
    let step = (files.len() / limit.min(files.len()).max(1)).max(1);
    let files: Vec<_> = files.into_iter().step_by(step).take(limit).collect();
    let (mut times, mut fails) = (Vec::new(), Vec::new());
    for f in &files {
        let t = Instant::now();
        let r = inspect(f, &InspectOptions::default());
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        match r {
            Ok(i) => {
                println!("{ms:8.1} ms {:6} KB {:3}p {:?} {:?} {}", size / 1024, i.page_count, i.kind, i.text_quality, f.display());
                times.push(ms);
            }
            Err(e) => {
                println!("{ms:8.1} ms FAIL {e} {}", f.display());
                fails.push((f.clone(), e.to_string()));
            }
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !times.is_empty() {
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        let p95 = times[((times.len() as f64 * 0.95).ceil() as usize).saturating_sub(1).min(times.len() - 1)];
        println!("files={} ok={} fail={} mean={mean:.1}ms median={:.1}ms p95={p95:.1}ms max={:.1}ms", files.len(), times.len(), fails.len(), times[times.len() / 2], times[times.len() - 1]);
    }
}
