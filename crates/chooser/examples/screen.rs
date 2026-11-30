//! Read-only measurements against the real paperca DB.
//!   screen placeholders          iCloud placeholders (dataless=1): name-only verdicts
//!   screen unresolved [len ...]  unresolved blobs: name -> head cascade at each head length
//! Never reads PDF content; head text comes from the parsed/<sha>/head.txt cache.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Instant;

use futures::stream::{self, StreamExt};
use paperca_chooser::{CascadeOptions, Chooser, ChooserConfig, DecidedBy, ListingInfo};

fn app_dir() -> std::path::PathBuf {
    dirs::home_dir().unwrap().join("Library/Application Support/paperca")
}

fn sql(q: &str) -> Vec<Vec<String>> {
    let db = format!("file:{}?mode=ro", app_dir().join("paperca.db").display());
    let out = Command::new("sqlite3").args(["-readonly", "-separator", "\t", &db, q]).output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split('\t').map(String::from).collect())
        .collect()
}

fn mdls(path: &str) -> (Option<String>, Option<Vec<String>>) {
    let run = |attr: &str| {
        let o = Command::new("mdls").args(["-raw", "-nullMarker", "", "-name", attr, path]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let t = run("kMDItemTitle");
    let a = run("kMDItemAuthors");
    let authors: Vec<String> = a
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"').map(|x| x.trim_end_matches(',').trim_end_matches('"').to_string()))
        .collect();
    (
        Some(t.trim().to_string()).filter(|s| !s.is_empty()),
        Some(authors).filter(|a| !a.is_empty()),
    )
}

fn listing(path: &str, size: u64, where_from: Option<String>) -> ListingInfo {
    let home = dirs::home_dir().unwrap();
    let p = std::path::Path::new(path);
    let folder = p.parent().and_then(|d| d.strip_prefix(&home).ok()).map(|d| d.display().to_string()).unwrap_or_default();
    let (t, a) = mdls(path);
    ListingInfo {
        file_name: p.file_name().unwrap().to_string_lossy().into(),
        folder_path: folder,
        size_bytes: size,
        spotlight_title: t,
        spotlight_authors: a,
        where_from: where_from.filter(|s| !s.is_empty()),
    }
}

fn top_folder(l: &ListingInfo) -> String {
    l.folder_path.split('/').take(2).collect::<Vec<_>>().join("/")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let c = Chooser::new(ChooserConfig::default());
    match args.first().map(String::as_str) {
        Some("placeholders") => placeholders(&c).await,
        Some("unresolved") => {
            let lens: Vec<usize> = args[1..].iter().filter_map(|s| s.parse().ok()).collect();
            unresolved(&c, if lens.is_empty() { vec![100, 300, 600] } else { lens }).await
        }
        _ => eprintln!("usage: screen placeholders | screen unresolved [len ...]"),
    }
    c.shutdown().await;
    Ok(())
}

async fn placeholders(c: &Chooser) {
    let rows = sql("select path,size from files where dataless=1");
    let items: Vec<ListingInfo> =
        rows.iter().map(|r| listing(&r[0], r[1].parse().unwrap_or(0), None)).collect();
    let t0 = Instant::now();
    let mut res = Vec::new();
    for l in &items {
        let t = Instant::now();
        let v = c.likely_paper_from_listing(l).await.unwrap();
        res.push((l, v, t.elapsed().as_millis()));
    }
    let total = t0.elapsed();
    let mut by_label: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_folder: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    for (l, v, _) in &res {
        *by_label.entry(v.label.as_str()).or_default() += 1;
        *by_folder.entry(top_folder(l)).or_default().entry(v.label.as_str()).or_default() += 1;
    }
    println!("n={} total={:.1}s mean={} ms/file", res.len(), total.as_secs_f32(), total.as_millis() / res.len().max(1) as u128);
    println!("labels: {by_label:?}");
    for (f, m) in &by_folder {
        println!("  {f}: {m:?}");
    }
    for (l, v, ms) in &res {
        if v.label.as_str() != "not_paper" {
            println!("{:<9} p={:.2} conf={:.2} {}ms  {}/{}", v.label.as_str(), v.p_paper, v.confidence, ms, l.folder_path, l.file_name);
        }
    }
}

async fn unresolved(c: &Chooser, lens: Vec<usize>) {
    let rows = sql(
        "select b.sha256, min(f.path), b.size, coalesce(max(f.where_from),'') from blobs b \
         join files f on f.blob_sha=b.sha256 and f.state='present' \
         where b.work_id is null and (b.inspect_state='failed' or b.meta_state in ('skipped','unresolved','failed')) \
         group by b.sha256 order by b.sha256",
    );
    let items: Vec<(String, ListingInfo)> = rows
        .iter()
        .map(|r| (r[0].clone(), listing(&r[1], r[2].parse().unwrap_or(0), Some(r[3].clone()))))
        .collect();
    println!("unresolved blobs: {}", items.len());
    for len in lens {
        let opts = CascadeOptions { head_chars: len, ..Default::default() };
        let t0 = Instant::now();
        let out: Vec<_> = stream::iter(items.iter().enumerate())
            .map(|(i, (sha, l))| {
                let opts = opts.clone();
                async move {
                    let path = app_dir().join("parsed").join(sha).join("head.txt");
                    let t = Instant::now();
                    let v = c
                        .classify_cascade(l, || async move { tokio::fs::read_to_string(path).await.ok() }, &opts)
                        .await;
                    (i, v, t.elapsed().as_millis())
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;
        let wall = t0.elapsed();
        let mut out: Vec<_> = out.into_iter().filter_map(|(i, v, ms)| v.ok().map(|v| (i, v, ms))).collect();
        out.sort_by_key(|x| x.0);
        let by_name = out.iter().filter(|x| x.1.decided_by == DecidedBy::Name).count();
        let mut labels: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for (_, v, _) in &out {
            let by = if v.decided_by == DecidedBy::Name { "name" } else { "head" };
            *labels.entry((by, v.label.as_str())).or_default() += 1;
        }
        println!("\n=== head_chars={len}: n={} name-settled={} head-step={} wall={:.0}s ({} ms/item wall, conc 4)",
            out.len(), by_name, out.len() - by_name, wall.as_secs_f32(), wall.as_millis() / out.len().max(1) as u128);
        println!("label counts (decided_by,label): {labels:?}");
        // 10 name-settled + 10 head-settled, evenly spread (file names only).
        let pick = |by: DecidedBy| -> Vec<&(usize, paperca_chooser::CascadeVerdict, u128)> {
            let v: Vec<_> = out.iter().filter(|x| x.1.decided_by == by).collect();
            let step = (v.len() / 10).max(1);
            v.into_iter().step_by(step).take(10).collect()
        };
        let mut sample = pick(DecidedBy::Name);
        sample.extend(pick(DecidedBy::Head));
        for (i, v, ms) in sample {
            let l = &items[*i].1;
            println!(
                "  {:<9} p={:.2} c={:.2} by={:<4} {:<16} {}ms  {}",
                v.label.as_str(),
                v.p_paper,
                v.confidence,
                if v.decided_by == DecidedBy::Name { "name" } else { "head" },
                v.doc_type.map(|d| format!("{d:?}")).unwrap_or_default(),
                ms,
                l.file_name
            );
        }
        if let Ok(dir) = std::env::var("SCREEN_TSV_DIR") {
            let mut t = String::new();
            for (i, v, _) in &out {
                t.push_str(&format!("{}\t{}\t{:.3}\t{:?}\t{:?}\t{}\n", items[*i].1.file_name, v.label.as_str(), v.p_paper, v.decided_by, v.doc_type, items[*i].1.folder_path));
            }
            let _ = std::fs::write(format!("{dir}/len{len}.tsv"), t);
        }
    }
}
