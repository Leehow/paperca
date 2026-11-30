//! bioRxiv / medRxiv `details/{server}/{doi}`: preprint record plus the published DOI.

use crate::http::{Http, Service};
use crate::text::{collapse_ws, non_empty, year_of};
use crate::{Result, normalize_doi};
use paperca_store::{Author, WorkMeta};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct BiorxivRecord {
    pub meta: WorkMeta,
    /// DOI of the journal version, when the preprint has been published.
    pub published_doi: Option<String>,
    pub version: Option<String>,
    pub server: String,
}

/// Only meaningful for `10.1101/...` DOIs; tries bioRxiv, then medRxiv.
pub async fn fetch(http: &Http, doi: &str) -> Result<Option<BiorxivRecord>> {
    if !doi.starts_with("10.1101/") {
        return Ok(None);
    }
    for server in ["biorxiv", "medrxiv"] {
        let url = format!("{}/details/{server}/{doi}", http.config().endpoints.biorxiv);
        if let Some(body) = http.get(Service::Biorxiv, &url).await?
            && let Some(r) = parse_details(&body)?
        {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

/// "Gordon, D. E.; Jang, G. M." -> structured authors.
fn parse_authors(s: &str) -> Vec<Author> {
    s.split(';')
        .filter_map(|a| {
            let a = a.trim();
            if a.is_empty() {
                return None;
            }
            Some(match a.split_once(',') {
                Some((fam, given)) => Author {
                    family: non_empty(fam),
                    given: non_empty(given),
                    orcid: None,
                },
                None => Author {
                    family: non_empty(a),
                    given: None,
                    orcid: None,
                },
            })
        })
        .collect()
}

/// Parse the response; the latest version is the last collection entry. `None` = no records.
pub fn parse_details(body: &str) -> Result<Option<BiorxivRecord>> {
    let root: Value = serde_json::from_str(body)?;
    let Some(rec) = root["collection"].as_array().and_then(|c| c.last()) else {
        return Ok(None);
    };
    let s = |k: &str| rec[k].as_str().and_then(non_empty);
    let date = s("date");
    let published_doi = s("published")
        .filter(|p| !p.eq_ignore_ascii_case("NA"))
        .map(|p| normalize_doi(&p));
    let server = s("server")
        .unwrap_or_else(|| "biorxiv".into())
        .to_lowercase();
    Ok(Some(BiorxivRecord {
        meta: WorkMeta {
            title: s("title").map(|t| collapse_ws(&t)),
            authors: s("authors").map(|a| parse_authors(&a)).unwrap_or_default(),
            year: date.as_deref().and_then(year_of),
            date,
            venue: Some(
                if server == "medrxiv" {
                    "medRxiv"
                } else {
                    "bioRxiv"
                }
                .into(),
            ),
            doi: s("doi").map(|d| normalize_doi(&d)),
            abstract_text: s("abstract").map(|a| collapse_ws(&a)),
            work_type: Some("preprint".into()),
            ..Default::default()
        },
        published_doi,
        version: s("version"),
        server,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_published_preprint() {
        let r = parse_details(include_str!("../tests/fixtures/biorxiv_details.json"))
            .unwrap()
            .unwrap();
        assert_eq!(r.meta.doi.as_deref(), Some("10.1101/2020.03.22.002386"));
        assert_eq!(
            r.published_doi.as_deref(),
            Some("10.1038/s41586-020-2286-9")
        );
        assert_eq!(r.meta.authors[0].family.as_deref(), Some("Gordon"));
        assert_eq!(r.meta.authors[0].given.as_deref(), Some("D. E."));
        assert!(r.meta.title.unwrap().starts_with("A SARS-CoV-2-Human"));
        assert_eq!(r.version.as_deref(), Some("3"));
        assert_eq!(r.meta.venue.as_deref(), Some("bioRxiv"));
    }

    #[test]
    fn empty_collection() {
        assert!(
            parse_details(r#"{"messages":[{"status":"no posts found"}],"collection":[]}"#)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn na_published_is_none() {
        let r = parse_details(r#"{"collection":[{"doi":"10.1101/x","title":"T","authors":"A, B.","published":"NA","date":"2021-01-02"}]}"#)
            .unwrap()
            .unwrap();
        assert!(r.published_doi.is_none());
        assert_eq!(r.meta.year, Some(2021));
    }
}
