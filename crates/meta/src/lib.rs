//! paperca-meta: bibliographic metadata resolution (DESIGN 6.5 / 6.6).
//!
//! Given the identifiers and first-page text extracted from a PDF, fetch records from
//! Crossref, OpenAlex, arXiv, bioRxiv and NCBI, verify the record really is this PDF
//! (title match against the first page), and merge them field by field with provenance.
//! No LLM is involved at this stage.

mod arxiv;
mod biorxiv;
mod cache;
mod crossref;
mod error;
mod http;
mod idconv;
mod literature;
mod openalex;
mod resolver;
mod text;
mod title_search;
mod verify;

pub use error::{Error, Result};
pub use http::{Endpoints, Http, MetaConfig, Service};
pub use literature::{LitHit, LitKeys, LitLink, LitQuery, LitResult, probe_source, search_literature};
pub use paperca_store::{Author, FieldSource, WorkMeta};
pub use resolver::{MetaInput, Resolution, Resolved, Resolver};
pub use title_search::{
    TITLE_SEARCH_ACCEPT, TITLE_SEARCH_YEAR_SLACK, TitleMatch, TitleQuery, TitleSource, best_candidate, check_candidate,
    first_author_matches,
};
pub use verify::{TITLE_ACCEPT, TITLE_MATCH_VERSION, title_score, title_similarity};

/// Per-service record parsers, exposed for tests and tooling.
pub mod parse {
    pub use crate::arxiv::{ArxivRecord, parse_feed as arxiv_feed};
    pub use crate::biorxiv::{BiorxivRecord, parse_details as biorxiv_details};
    pub use crate::crossref::parse as crossref;
    pub use crate::idconv::{IdRecord, parse as idconv};
    pub use crate::openalex::parse as openalex;
}

/// Lowercase, trim and strip URL / `doi:` prefixes from a DOI.
pub fn normalize_doi(s: &str) -> String {
    let t = s.trim();
    let lower = t.to_lowercase();
    let mut r = lower.as_str();
    for p in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
    ] {
        if let Some(rest) = r.strip_prefix(p) {
            r = rest;
            break;
        }
    }
    r.trim().trim_end_matches(['.', ',', ';']).to_string()
}
