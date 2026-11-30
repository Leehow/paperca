//! Live API checks. `cargo test -p paperca-meta --test live -- --ignored`

use paperca_meta::{MetaConfig, MetaInput, Resolution, Resolver};

fn resolver(name: &str) -> Resolver {
    let dir = std::env::temp_dir().join(format!("paperca-meta-live-{name}"));
    Resolver::new(MetaConfig::new(dir)).unwrap()
}

#[tokio::test]
#[ignore]
async fn nature_doi_verified_against_head_text() {
    let input = MetaInput {
        dois: vec![
            "10.1000/cited.in.references".into(),
            "10.1038/nature05994".into(),
        ],
        head_text:
            "The molecular architecture of cadherins in native epidermal desmosomes Nature 450"
                .into(),
        ..Default::default()
    };
    let r = resolver("nature").resolve(&input).await.unwrap();
    let r = r.resolved().expect("resolved");
    assert!(r.verified);
    assert_eq!(r.meta.doi.as_deref(), Some("10.1038/nature05994"));
    assert!(r.meta.cited_by_count.unwrap_or(0) > 100);
}

#[tokio::test]
#[ignore]
async fn wrong_doi_is_unresolved() {
    let input = MetaInput {
        dois: vec!["10.1038/nature05994".into()],
        head_text: "Attention Is All You Need Ashish Vaswani Google Brain Abstract The dominant sequence transduction models".into(),
        ..Default::default()
    };
    assert!(matches!(
        resolver("wrong").resolve(&input).await.unwrap(),
        Resolution::Unresolved { .. }
    ));
}

#[tokio::test]
#[ignore]
async fn arxiv_attention() {
    let input = MetaInput {
        arxiv_ids: vec!["1706.03762v5".into()],
        head_text: "Attention Is All You Need Ashish Vaswani Google Brain".into(),
        ..Default::default()
    };
    let r = resolver("arxiv").resolve(&input).await.unwrap();
    let r = r.resolved().expect("resolved");
    assert_eq!(r.meta.arxiv_id.as_deref(), Some("1706.03762"));
    assert_eq!(r.meta.authors.len(), 8);
}

#[tokio::test]
#[ignore]
async fn biorxiv_published_link() {
    let input = MetaInput {
        dois: vec!["10.1101/2020.03.22.002386".into()],
        head_text: "A SARS-CoV-2-Human Protein-Protein Interaction Map Reveals Drug Targets and Potential Drug-Repurposing".into(),
        ..Default::default()
    };
    let r = resolver("biorxiv").resolve(&input).await.unwrap();
    let r = r.resolved().expect("resolved");
    assert_eq!(
        r.published_version_doi.as_deref(),
        Some("10.1038/s41586-020-2286-9")
    );
}

#[tokio::test]
#[ignore]
async fn pmcid_maps_to_doi() {
    let input = MetaInput {
        pmcid: Some("PMC3531190".into()),
        ..Default::default()
    };
    let r = resolver("pmc").resolve(&input).await.unwrap();
    let r = r.resolved().expect("resolved");
    assert_eq!(r.meta.doi.as_deref(), Some("10.1093/nar/gks1195"));
    assert_eq!(r.meta.pmcid.as_deref(), Some("PMC3531190"));
}
