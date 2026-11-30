//! Tiny CLI over the chooser.
//!   ask choice "<state>" "<question>" opt1 opt2 ...
//!   ask noul "<state>" "<question>"
//!   ask listing <file_name> [folder] [size_mb]
//!   ask head <file_name> "<head text>"
//! Set ASK_NO_DEBIAS=1 to disable order debiasing; ASK_TEMP=<t> for calibration.

use paperca_chooser::{Chooser, ChooserConfig, ListingInfo, LISTING_OPTIONS};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = ChooserConfig::default();
    if std::env::var_os("ASK_NO_DEBIAS").is_some() {
        cfg.debias_order = false;
    }
    if let Some(t) = std::env::var("ASK_TEMP").ok().and_then(|t| t.parse().ok()) {
        cfg.temperature = t;
    }
    let c = Chooser::new(cfg).with_recorder(|r| eprintln!("{}", serde_json::to_string(r).unwrap()));
    match a.first().map(String::as_str) {
        Some("choice") if a.len() >= 5 => {
            let opts: Vec<&str> = a[3..].iter().map(String::as_str).collect();
            let r = c.choice(&a[1], &a[2], &opts).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Some("noul") if a.len() == 3 => println!("{:.4}", c.noul(&a[1], &a[2]).await?),
        Some("listing") if a.len() >= 2 => {
            let l = ListingInfo {
                file_name: a[1].clone(),
                folder_path: a.get(2).cloned().unwrap_or_default(),
                size_bytes: (a.get(3).and_then(|s| s.parse::<f64>().ok()).unwrap_or(1.0) * 1_048_576.0) as u64,
                ..Default::default()
            };
            let v = c.likely_paper_from_listing(&l).await?;
            println!("{} p_paper={:.3} conf={:.2}", v.label.as_str(), v.p_paper, v.confidence);
            for (o, p) in LISTING_OPTIONS.iter().zip(&v.probabilities) {
                println!("  {p:.3}  {}", &o[..o.len().min(60)]);
            }
        }
        Some("head") if a.len() == 3 => {
            let d = c.doc_type_from_head(&a[2], &a[1]).await?;
            println!("{:?} p_paper={:.3} conf={:.2}", d.doc_type, d.p_paper, d.confidence);
            for (t, p) in &d.probabilities {
                println!("  {p:.3}  {t:?}");
            }
        }
        _ => eprintln!("usage: see file header"),
    }
    c.shutdown().await;
    Ok(())
}
