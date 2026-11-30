//! Resolve one identifier and print the result.
//!
//!   cargo run -p paperca-meta --example resolve -- 10.1038/nature05994 [--head "first page text"]
//!
//! Accepts a DOI (`10.…`), arXiv id (`1706.03762`, `arxiv:…`), PMCID (`PMC…`) or PMID (digits).
//! Env: `PAPERCA_MAILTO` (polite pool contact), `PAPERCA_META_CACHE` (cache dir).

use paperca_meta::{MetaConfig, MetaInput, Resolution, Resolver};

fn is_arxiv(s: &str) -> bool {
    let b = s.as_bytes();
    s.to_lowercase().starts_with("arxiv:")
        || (b.len() > 5 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'.')
        || (s.contains('/') && !s.starts_with("10."))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut id = None;
    let mut head = String::new();
    while let Some(a) = args.next() {
        if a == "--head" {
            head = args.next().unwrap_or_default();
        } else {
            id = Some(a);
        }
    }
    let Some(id) = id else {
        eprintln!("usage: resolve <doi|arxiv-id|PMC…|pmid> [--head TEXT]");
        std::process::exit(2);
    };

    let mut input = MetaInput {
        head_text: head,
        ..Default::default()
    };
    if id.starts_with("10.") {
        input.dois.push(id);
    } else if id.to_uppercase().starts_with("PMC") {
        input.pmcid = Some(id.to_uppercase());
    } else if is_arxiv(&id) {
        input.arxiv_ids.push(id);
    } else {
        input.pmid = Some(id);
    }

    let cache = std::env::var("PAPERCA_META_CACHE").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("paperca-meta-cache")
            .display()
            .to_string()
    });
    let cfg = MetaConfig::new(cache).with_mailto(std::env::var("PAPERCA_MAILTO").ok());
    match Resolver::new(cfg)?.resolve(&input).await? {
        Resolution::Resolved(r) => {
            let m = &r.meta;
            println!(
                "verified: {}  (title score {:.2})",
                r.verified, r.title_score
            );
            println!("title:    {}", m.title.as_deref().unwrap_or("-"));
            let names: Vec<String> = m
                .authors
                .iter()
                .take(6)
                .map(|a| {
                    let o = a
                        .orcid
                        .as_deref()
                        .map(|o| format!(" [{o}]"))
                        .unwrap_or_default();
                    format!("{}{o}", a.family.as_deref().unwrap_or("?"))
                })
                .collect();
            println!("authors:  {} ({} total)", names.join(", "), m.authors.len());
            println!(
                "venue:    {} {} {} {}  year {:?}  date {:?}",
                m.venue.as_deref().unwrap_or("-"),
                m.volume.as_deref().unwrap_or(""),
                m.issue.as_deref().unwrap_or(""),
                m.pages.as_deref().unwrap_or(""),
                m.year,
                m.date
            );
            println!(
                "ids:      doi={:?} arxiv={:?} pmid={:?} pmcid={:?} openalex={:?}",
                m.doi, m.arxiv_id, m.pmid, m.pmcid, m.openalex_id
            );
            println!(
                "other:    type={:?} lang={:?} cited_by={:?} refs={} oa={:?}",
                m.work_type,
                m.language,
                m.cited_by_count,
                m.referenced_openalex_ids.len(),
                m.oa_url
            );
            println!(
                "abstract: {}",
                m.abstract_text
                    .as_deref()
                    .map_or("-".into(), |a| a.chars().take(160).collect::<String>())
            );
            println!("published version: {:?}", r.published_version_doi);
            for p in &r.provenance {
                println!("  {:<24} {:<9} {:.2}", p.field, p.source, p.confidence);
            }
        }
        Resolution::Unresolved { reason } => println!("UNRESOLVED: {reason}"),
    }
    Ok(())
}
