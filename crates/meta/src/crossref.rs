//! Crossref `/works/{doi}`.

use crate::http::{Http, Service};
use crate::text::{bare_orcid, encode_path, encode_query, isbn13, non_empty, strip_markup};
use crate::{Result, normalize_doi};
use paperca_store::{Author, WorkMeta};
use serde_json::Value;

pub async fn fetch(http: &Http, doi: &str) -> Result<Option<WorkMeta>> {
    let url = format!(
        "{}/works/{}",
        http.config().endpoints.crossref,
        encode_path(doi)
    );
    match http.get(Service::Crossref, &url).await? {
        Some(body) => Ok(Some(parse(&body)?)),
        None => Ok(None),
    }
}

fn first_str(v: &Value) -> Option<String> {
    v.as_array()?
        .first()?
        .as_str()
        .and_then(|s| non_empty(strip_markup(s)))
}

/// (year, ISO date) from a Crossref `date-parts` object.
fn date_of(v: &Value) -> Option<(i32, String)> {
    let parts = v.get("date-parts")?.as_array()?.first()?.as_array()?;
    let y = parts.first()?.as_i64()? as i32;
    let mut s = format!("{y:04}");
    if let Some(m) = parts.get(1).and_then(Value::as_i64) {
        s.push_str(&format!("-{m:02}"));
        if let Some(d) = parts.get(2).and_then(Value::as_i64) {
            s.push_str(&format!("-{d:02}"));
        }
    }
    Some((y, s))
}

/// Candidates for a title (`/works?query.bibliographic=`, top [`SEARCH_ROWS`]).
pub async fn search_title(http: &Http, title: &str) -> Result<Vec<WorkMeta>> {
    let url = format!(
        "{}/works?query.bibliographic={}&rows={SEARCH_ROWS}",
        http.config().endpoints.crossref,
        encode_query(title)
    );
    match http.get(Service::Crossref, &url).await? {
        Some(body) => parse_search(&body),
        None => Ok(Vec::new()),
    }
}

/// Book records carrying `isbn` (`/works?filter=isbn:`): the book itself and often its chapters.
pub async fn search_isbn(http: &Http, isbn: &str) -> Result<Vec<WorkMeta>> {
    let url = format!(
        "{}/works?filter=isbn:{}&rows={ISBN_ROWS}",
        http.config().endpoints.crossref,
        encode_query(isbn)
    );
    match http.get(Service::Crossref, &url).await? {
        Some(body) => parse_search(&body),
        None => Ok(Vec::new()),
    }
}

/// Records requested per ISBN (a book and its chapters share the ISBN).
pub const ISBN_ROWS: usize = 20;

/// Records requested per title search.
pub const SEARCH_ROWS: usize = 5;

/// A `/works?query...` response: `{"message": {"items": [work, ...]}}`.
pub fn parse_search(body: &str) -> Result<Vec<WorkMeta>> {
    let root: Value = serde_json::from_str(body)?;
    Ok(root["message"]["items"]
        .as_array()
        .map(|a| a.iter().map(parse_message).collect())
        .unwrap_or_default())
}

pub fn parse(body: &str) -> Result<WorkMeta> {
    let root: Value = serde_json::from_str(body)?;
    Ok(parse_message(&root["message"]))
}

fn parse_message(m: &Value) -> WorkMeta {
    let str_of = |k: &str| m[k].as_str().and_then(|s| non_empty(strip_markup(s)));

    let mut title = first_str(&m["title"]);
    if let (Some(t), Some(sub)) = (&title, first_str(&m["subtitle"]))
        && !t.to_lowercase().contains(&sub.to_lowercase())
    {
        title = Some(format!("{t}: {sub}"));
    }

    let authors: Vec<Author> = m["author"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let family = x["family"].as_str().and_then(non_empty);
                    let given = x["given"].as_str().and_then(non_empty);
                    // Consortia come as {"name": "..."}.
                    let family = family.or_else(|| x["name"].as_str().and_then(non_empty));
                    if family.is_none() && given.is_none() {
                        return None;
                    }
                    Some(Author {
                        family,
                        given,
                        orcid: x["ORCID"].as_str().and_then(bare_orcid),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let names = |k: &str| -> Vec<Author> {
        m[k].as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let family = x["family"].as_str().and_then(non_empty).or_else(|| x["name"].as_str().and_then(non_empty));
                        let given = x["given"].as_str().and_then(non_empty);
                        (family.is_some() || given.is_some()).then(|| Author { family, given, orcid: x["ORCID"].as_str().and_then(bare_orcid) })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    // An edited book has editors, no authors.
    let authors = if authors.is_empty() { names("editor") } else { authors };

    let work_type = str_of("type");
    let containers: Vec<String> = m["container-title"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().and_then(|s| non_empty(strip_markup(s)))).collect())
        .unwrap_or_default();
    let (venue, series) = match work_type.as_deref() {
        // A whole book's container is its series.
        t if paperca_store::is_whole_book(t) => (None, containers.first().cloned()),
        // A part of a book: its container is the book, then the series.
        Some(t) if paperca_store::BOOK_PART_TYPES.contains(&t) => (containers.first().cloned(), containers.get(1).cloned()),
        _ => (containers.first().cloned(), None),
    };
    let mut isbns: Vec<String> = Vec::new();
    let isbn_values = m["isbn-type"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x["value"].as_str()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(m["ISBN"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default());
    for v in isbn_values {
        if let Some(i) = isbn13(v)
            && !isbns.contains(&i)
        {
            isbns.push(i);
        }
    }

    let when = ["published", "issued", "published-print", "published-online"]
        .iter()
        .find_map(|k| date_of(&m[*k]));

    WorkMeta {
        title,
        authors,
        year: when.as_ref().map(|w| w.0),
        date: when.map(|w| w.1),
        venue,
        series,
        isbns,
        publisher: str_of("publisher"),
        volume: str_of("volume"),
        issue: str_of("issue"),
        pages: str_of("page"),
        doi: m["DOI"].as_str().map(normalize_doi),
        abstract_text: str_of("abstract").map(|a| {
            // JATS abstracts start with an "Abstract" label element.
            a.strip_prefix("Abstract ").map(str::to_string).unwrap_or(a)
        }),
        language: str_of("language"),
        work_type,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nature_fixture() {
        let m = parse(include_str!("../tests/fixtures/crossref_nature05994.json")).unwrap();
        assert!(
            m.title
                .as_deref()
                .unwrap()
                .starts_with("The molecular architecture of cadherins")
        );
        assert_eq!(m.issue.as_deref(), Some("7171"));
        assert_eq!(m.doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(m.venue.as_deref(), Some("Nature"));
        assert_eq!(m.year, Some(2007));
        assert_eq!(m.volume.as_deref(), Some("450"));
        assert_eq!(m.pages.as_deref(), Some("832-837"));
        assert_eq!(m.authors[0].family.as_deref(), Some("Al-Amoudi"));
        assert_eq!(m.authors[0].given.as_deref(), Some("Ashraf"));
        assert_eq!(m.work_type.as_deref(), Some("journal-article"));
        assert!(m.date.as_deref().unwrap().starts_with("2007"));
    }

    #[test]
    fn parses_a_book_record() {
        let m = parse(include_str!("../tests/fixtures/crossref_book_978-3-031-51171-4.json")).unwrap();
        assert_eq!(m.title.as_deref(), Some("Cryo-Electron Tomography: Structural Biology in situ"));
        assert_eq!(m.work_type.as_deref(), Some("book"));
        // a book's container is its series, not a venue
        assert_eq!(m.series.as_deref(), Some("Focus on Structural Biology"));
        assert_eq!(m.venue, None);
        assert_eq!(m.isbns, ["9783031511707", "9783031511714"]);
        assert_eq!(m.publisher.as_deref(), Some("Springer International Publishing"));
        // editors stand in for authors
        assert_eq!(m.authors[0].family.as_deref(), Some("Förster"));
    }

    #[test]
    fn parses_title_search_items() {
        let v = parse_search(include_str!("../tests/fixtures/crossref_search_cadherins.json")).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].authors[0].family.as_deref(), Some("Doe"));
        assert_eq!(v[1].doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(v[1].year, Some(2007));
        assert!(parse_search(r#"{"message":{"items":[]}}"#).unwrap().is_empty());
    }
}
