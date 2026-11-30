//! Synthetic benchmark: `cargo run --release -p paperca-index --example bench [n_docs] [chars]`.
use std::time::Instant;

use paperca_index::{Index, SearchQuery, WorkDoc};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Zipf-ish: small indices much more likely.
    fn zipf(&mut self, n: usize) -> usize {
        let u = (self.next() % 1_000_000) as f64 / 1e6;
        ((n as f64).powf(u) - 1.0) as usize % n
    }
}

fn main() {
    let n_docs: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(2500);
    let chars: usize = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(40_000);
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let syl = ["ta", "mo", "gra", "phy", "ri", "bo", "so", "me", "nu", "cle", "ar", "pore", "av", "er", "ag", "ing", "cry", "ele", "ctr", "on", "mi", "cro", "sco", "py"];
    let en: Vec<String> = (0..20_000)
        .map(|_| (0..2 + rng.next() as usize % 3).map(|_| syl[rng.next() as usize % syl.len()]).collect::<String>() + &format!("{}", rng.next() % 50))
        .collect();
    let zh: Vec<String> = (0..4_000)
        .map(|_| (0..2 + rng.next() as usize % 2).map(|_| char::from_u32(0x4E00 + (rng.next() % 2500) as u32).unwrap()).collect::<String>())
        .collect();

    let dir = std::env::temp_dir().join(format!("paperca-index-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let idx = Index::open_or_create(&dir).unwrap();
    let t0 = Instant::now();
    {
        let mut w = idx.writer().unwrap();
        for id in 0..n_docs {
            let mut full = String::with_capacity(chars + 16);
            while full.len() < chars * 5 / 4 && full.chars().count() < chars {
                if rng.next() % 10 < 3 {
                    full.push_str(&zh[rng.zipf(zh.len())]);
                    if rng.next() % 8 == 0 {
                        full.push('，');
                    }
                } else {
                    full.push_str(&en[rng.zipf(en.len())]);
                    full.push(' ');
                }
            }
            let d = WorkDoc {
                work_id: id as i64,
                title: format!("{} {} {}", en[rng.zipf(en.len())], en[rng.zipf(en.len())], zh[rng.zipf(zh.len())]),
                authors: vec![format!("Author{} Name{}", rng.next() % 800, rng.next() % 800)],
                abstract_text: (0..60).map(|_| en[rng.zipf(en.len())].as_str()).collect::<Vec<_>>().join(" "),
                venue: "Journal of Synthetic Data".into(),
                year: Some(2000 + (rng.next() % 25) as i32),
                keywords: vec![en[rng.zipf(en.len())].clone(), zh[rng.zipf(zh.len())].clone()],
                doi: Some(format!("10.1000/syn.{id}")),
                file_names: vec![format!("paper_{id}.pdf")],
                fulltext: full,
            };
            w.upsert(&d).unwrap();
        }
        w.commit().unwrap();
    }
    let build = t0.elapsed();
    let size: u64 = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum();
    println!("docs={n_docs} fulltext_chars~{chars} build={:.1}s size={:.1} MB", build.as_secs_f64(), size as f64 / 1e6);

    let mut qs: Vec<SearchQuery> = Vec::new();
    for i in 0..300 {
        let text = match i % 6 {
            0 => en[rng.zipf(200)].clone(),
            1 => format!("{} {}", en[rng.zipf(500)], en[rng.zipf(500)]),
            2 => zh[rng.zipf(300)].clone(),
            3 => format!("{} {}", en[rng.zipf(300)], zh[rng.zipf(300)]),
            4 => format!("\"{} {}\"", en[rng.zipf(100)], en[rng.zipf(100)]),
            _ => format!("{} -{}", en[rng.zipf(100)], en[rng.zipf(100)]),
        };
        let mut q = SearchQuery::new(text);
        q.limit = 20;
        if i % 5 == 0 {
            q.year_from = Some(2010);
        }
        qs.push(q);
    }
    for q in qs.iter().take(20) {
        idx.search(q).unwrap(); // warm up
    }
    let mut lat: Vec<f64> = qs.iter().map(|q| {
        let t = Instant::now();
        let _ = idx.search(q).unwrap();
        t.elapsed().as_secs_f64() * 1000.0
    }).collect();
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("queries={} p50={:.1} ms p95={:.1} ms max={:.1} ms", lat.len(), lat[lat.len() / 2], lat[lat.len() * 95 / 100], lat[lat.len() - 1]);
    let _ = std::fs::remove_dir_all(&dir);
}
