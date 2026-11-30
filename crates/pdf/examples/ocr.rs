//! `cargo run --release -p paperca-pdf --example ocr -- <file.pdf> [pages, e.g. 1,2 or 1-3]`
//! OCRs pages of one PDF (read-only) with the T1 engine and prints the text and timing.
use paperca_pdf::{ocr_available, ocr_pages};
use std::path::Path;
use std::time::Instant;

fn parse_pages(s: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in s.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                    out.extend(a..=b);
                }
            }
            None => out.extend(part.trim().parse::<u32>().ok()),
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(file) = args.first() else {
        eprintln!("usage: ocr <file.pdf> [pages]");
        std::process::exit(2);
    };
    if !ocr_available() {
        eprintln!("OCR is not available on this platform");
        std::process::exit(1);
    }
    let pages = args.get(1).map(|s| parse_pages(s)).unwrap_or_else(|| vec![1]);
    let t = Instant::now();
    match ocr_pages(Path::new(file), &pages) {
        Ok(res) => {
            let secs = t.elapsed().as_secs_f64();
            for p in &res {
                println!(
                    "=== page {} — {} lines, {} chars, confidence {:.2}{}",
                    p.n,
                    p.lines,
                    p.text.chars().count(),
                    p.confidence,
                    p.error.as_deref().map(|e| format!(", error: {e}")).unwrap_or_default()
                );
                println!("{}", p.text);
            }
            println!(
                "--- {} page(s) in {secs:.2} s ({:.2} s/page)",
                res.len(),
                secs / res.len().max(1) as f64
            );
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
