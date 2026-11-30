//! OpenAlex `/works/{doi:|pmid:|pmcid:}...`.

use crate::http::{Http, Service};
use crate::text::{author_from_display, bare_orcid, encode_path, encode_query, non_empty, year_of};
use crate::{Result, normalize_doi};
use paperca_store::WorkMeta;
use serde_json::Value;

/// `key` is one of `doi`, `pmid`, `pmcid`.
pub async fn fetch(http: &Http, key: &str, id: &str) -> Result<Option<WorkMeta>> {
    let url = format!(
        "{}/works/{key}:{}",
        http.config().endpoints.openalex,
        encode_path(id)
    );
    match http.get(Service::OpenAlex, &url).await? {
        Some(body) => Ok(Some(parse(&body)?)),
        None => Ok(None),
    }
}

/// Rebuild plain text from `abstract_inverted_index` (`word -> [positions]`).
pub fn abstract_from_inverted(idx: &Value) -> Option<String> {
    let obj = idx.as_object()?;
    let mut words: Vec<(u64, &str)> = Vec::new();
    for (w, positions) in obj {
        for p in positions.as_array()? {
            words.push((p.as_u64()?, w.as_str()));
        }
    }
    if words.is_empty() {
        return None;
    }
    words.sort_by_key(|(p, _)| *p);
    non_empty(words.iter().map(|(_, w)| *w).collect::<Vec<_>>().join(" "))
}

fn short_id(s: &str) -> String {
    s.rsplit('/').next().unwrap_or(s).to_string()
}

/// Candidates for a title (`/works?search=`, top [`SEARCH_ROWS`]). Empty when none.
pub async fn search_title(http: &Http, title: &str) -> Result<Vec<WorkMeta>> {
    let url = format!(
        "{}/works?search={}&per-page={SEARCH_ROWS}",
        http.config().endpoints.openalex,
        encode_query(title)
    );
    match http.get(Service::OpenAlex, &url).await? {
        Some(body) => parse_search(&body),
        None => Ok(Vec::new()),
    }
}

/// Records requested per title search.
pub const SEARCH_ROWS: usize = 5;

/// A `/works?search=` response: `{"results": [work, ...]}`.
pub fn parse_search(body: &str) -> Result<Vec<WorkMeta>> {
    let root: Value = serde_json::from_str(body)?;
    Ok(root["results"]
        .as_array()
        .map(|a| a.iter().map(parse_value).collect())
        .unwrap_or_default())
}

pub fn parse(body: &str) -> Result<WorkMeta> {
    let w: Value = serde_json::from_str(body)?;
    Ok(parse_value(&w))
}

fn parse_value(w: &Value) -> WorkMeta {
    let s = |v: &Value| v.as_str().and_then(non_empty);

    let authors = w["authorships"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let name = x["author"]["display_name"].as_str()?;
                    Some(author_from_display(
                        name,
                        x["author"]["orcid"].as_str().and_then(bare_orcid),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let biblio = &w["biblio"];
    let pages = match (s(&biblio["first_page"]), s(&biblio["last_page"])) {
        (Some(a), Some(b)) if a != b => Some(format!("{a}-{b}")),
        (Some(a), _) => Some(a),
        _ => None,
    };

    let oa_url = s(&w["open_access"]["oa_url"])
        .or_else(|| s(&w["best_oa_location"]["pdf_url"]))
        .or_else(|| s(&w["best_oa_location"]["landing_page_url"]));

    let date = s(&w["publication_date"]);
    let book_series = w["primary_location"]["source"]["type"].as_str() == Some("book series");
    WorkMeta {
        title: s(&w["title"]).or_else(|| s(&w["display_name"])),
        authors,
        year: w["publication_year"]
            .as_i64()
            .map(|y| y as i32)
            .or_else(|| date.as_deref().and_then(year_of)),
        date,
        // A book's source is its series ("book series"), not a venue.
        venue: (!book_series).then(|| s(&w["primary_location"]["source"]["display_name"])).flatten(),
        series: book_series.then(|| s(&w["primary_location"]["source"]["display_name"])).flatten(),
        volume: s(&biblio["volume"]),
        issue: s(&biblio["issue"]),
        pages,
        doi: s(&w["doi"]).map(|d| normalize_doi(&d)),
        pmid: s(&w["ids"]["pmid"]).map(|p| short_id(&p)),
        pmcid: s(&w["ids"]["pmcid"]).map(|p| short_id(&p).to_uppercase()),
        openalex_id: s(&w["id"]).map(|i| short_id(&i)),
        abstract_text: abstract_from_inverted(&w["abstract_inverted_index"]),
        language: s(&w["language"]),
        work_type: s(&w["type"]),
        oa_url,
        cited_by_count: w["cited_by_count"].as_i64(),
        referenced_openalex_ids: w["referenced_works"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(short_id)).collect())
            .unwrap_or_default(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nature_fixture() {
        let m = parse(include_str!("../tests/fixtures/openalex_nature05994.json")).unwrap();
        assert_eq!(m.openalex_id.as_deref(), Some("W1993229863"));
        assert_eq!(m.doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(m.pmid.as_deref(), Some("18064004"));
        assert_eq!(m.venue.as_deref(), Some("Nature"));
        assert_eq!(m.pages.as_deref(), Some("832-837"));
        assert_eq!(m.referenced_openalex_ids.len(), 38);
        assert!(m.referenced_openalex_ids[0].starts_with('W'));
        assert_eq!(m.cited_by_count, Some(278));
        assert_eq!(m.year, Some(2007));
        assert!(m.authors.len() > 3);
        assert_eq!(m.authors[0].orcid.as_deref(), Some("0000-0002-3349-1948"));
        // Nature withholds this abstract from OpenAlex (null index).
        assert!(m.abstract_text.is_none());
        let with = parse(r#"{"id":"https://openalex.org/W1","title":"T","abstract_inverted_index":{"B":[1],"A":[0]}}"#).unwrap();
        assert_eq!(with.abstract_text.as_deref(), Some("A B"));
    }

    #[test]
    fn parses_title_search_results() {
        let v = parse_search(include_str!("../tests/fixtures/openalex_search_cadherins.json")).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].year, Some(2010));
        assert_eq!(v[1].doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(v[1].authors[0].family.as_deref(), Some("Al‐Amoudi"));
        assert!(parse_search(r#"{"results":[]}"#).unwrap().is_empty());
        assert!(parse_search(r#"{"error":"x"}"#).unwrap().is_empty());
    }

    #[test]
    fn inverted_index_roundtrip() {
        let v: Value = serde_json::from_str(r#"{"world":[1],"Hello":[0],"again":[2,3]}"#).unwrap();
        assert_eq!(
            abstract_from_inverted(&v).unwrap(),
            "Hello world again again"
        );
        assert!(abstract_from_inverted(&Value::Null).is_none());
    }
}
