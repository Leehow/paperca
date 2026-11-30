//! Searching the scholarly literature online (the assistant's `search_online`): Semantic
//! Scholar, OpenAlex, PubMed, IEEE Xplore and ScienceDirect at once, merged by DOI, each paper
//! with the places it can be read or downloaded. Open-access PDFs (Semantic Scholar, OpenAlex,
//! PubMed Central, arXiv) are marked open; publisher pages usually need the user's access.
//!
//! Keys are optional except for IEEE and ScienceDirect, which are skipped without one. A
//! source that fails or times out is reported and the others still answer.

use crate::{Error, Result};
use futures::future::join_all;
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(25);
/// Results asked of each source.
const PER_SOURCE: usize = 10;

#[derive(Debug, Clone, Default)]
pub struct LitKeys {
    pub pubmed: Option<String>,
    pub semantic_scholar: Option<String>,
    pub ieee: Option<String>,
    pub elsevier: Option<String>,
    pub openalex: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LitQuery {
    pub query: String,
    pub limit: usize,
    pub year_from: Option<i32>,
    pub year_to: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LitLink {
    /// `pdf` or `page`.
    pub kind: &'static str,
    pub url: String,
    /// Where the link came from (`Semantic Scholar`, `PubMed Central`, …).
    pub via: &'static str,
    /// Readable without a subscription.
    pub open: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LitHit {
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    pub cited_by: Option<i64>,
    pub sources: Vec<&'static str>,
    pub links: Vec<LitLink>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LitResult {
    pub hits: Vec<LitHit>,
    /// Hits per source, in the order asked.
    pub counts: Vec<(&'static str, usize)>,
    /// Sources that could not answer, with why.
    pub errors: Vec<(&'static str, String)>,
}

// ------------------------------------------------------------------ small JSON helpers

fn s(v: &Value) -> Option<String> {
    match v {
        Value::String(x) if !x.trim().is_empty() => Some(x.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn year_of(v: &Value) -> Option<i32> {
    match v {
        Value::Number(n) => n.as_i64().map(|y| y as i32),
        Value::String(x) => x.get(..4).and_then(|y| y.parse().ok()),
        _ => None,
    }
}

/// A title as text: publisher markup (`<ce:italic>`, `<i>`) dropped, spaces collapsed, no
/// closing full stop (PubMed and Semantic Scholar end titles with one).
fn clean_title(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_end_matches('.').trim().to_string();
    (!t.is_empty()).then_some(t)
}

/// `10.1/ABC` from a DOI or a doi.org URL, lower-cased (DOIs are case-insensitive).
fn clean_doi(raw: &str) -> Option<String> {
    let d = raw.trim().trim_start_matches("https://doi.org/").trim_start_matches("http://doi.org/").trim_start_matches("doi:");
    d.starts_with("10.").then(|| d.to_ascii_lowercase())
}

fn link(kind: &'static str, url: Option<String>, via: &'static str, open: bool) -> Option<LitLink> {
    url.filter(|u| u.starts_with("http")).map(|url| LitLink { kind, url, via, open })
}

// ------------------------------------------------------------------ the sources (parse)

pub(crate) fn parse_s2(v: &Value) -> Vec<LitHit> {
    let empty = vec![];
    v["data"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|p| {
            let title = clean_title(&s(&p["title"])?)?;
            let ids = &p["externalIds"];
            let doi = s(&ids["DOI"]).and_then(|d| clean_doi(&d));
            let mut links: Vec<LitLink> = Vec::new();
            links.extend(link("pdf", s(&p["openAccessPdf"]["url"]), "Semantic Scholar", true));
            if let Some(a) = s(&ids["ArXiv"]) {
                links.extend(link("pdf", Some(format!("https://arxiv.org/pdf/{a}")), "arXiv", true));
            }
            if let Some(pmc) = s(&ids["PubMedCentral"]) {
                links.extend(link("pdf", Some(format!("https://pmc.ncbi.nlm.nih.gov/articles/PMC{}/pdf/", pmc.trim_start_matches("PMC"))), "PubMed Central", true));
            }
            // Semantic Scholar's own page is an abstract page, not the paper.
            links.extend(link("page", s(&p["url"]), "Semantic Scholar", false));
            Some(LitHit {
                title,
                authors: p["authors"].as_array().map(|a| a.iter().filter_map(|x| s(&x["name"])).collect()).unwrap_or_default(),
                year: year_of(&p["year"]),
                venue: s(&p["venue"]),
                doi,
                cited_by: p["citationCount"].as_i64(),
                sources: vec!["Semantic Scholar"],
                links,
            })
        })
        .collect()
}

pub(crate) fn parse_openalex(v: &Value) -> Vec<LitHit> {
    let empty = vec![];
    v["results"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|w| {
            let title = clean_title(&s(&w["display_name"]).or_else(|| s(&w["title"]))?)?;
            let mut links: Vec<LitLink> = Vec::new();
            links.extend(link("pdf", s(&w["best_oa_location"]["pdf_url"]), "OpenAlex", true));
            let oa = w["open_access"]["is_oa"].as_bool().unwrap_or(false);
            links.extend(link("page", s(&w["primary_location"]["landing_page_url"]).or_else(|| s(&w["doi"])), "出版方", oa));
            Some(LitHit {
                title,
                authors: w["authorships"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| s(&x["author"]["display_name"])).collect())
                    .unwrap_or_default(),
                year: year_of(&w["publication_year"]),
                venue: s(&w["primary_location"]["source"]["display_name"]),
                doi: s(&w["doi"]).and_then(|d| clean_doi(&d)),
                cited_by: w["cited_by_count"].as_i64(),
                sources: vec!["OpenAlex"],
                links,
            })
        })
        .collect()
}

/// PubMed `esummary` (JSON), in the order of `ids`.
pub(crate) fn parse_pubmed(v: &Value, ids: &[String]) -> Vec<LitHit> {
    ids.iter()
        .filter_map(|id| {
            let r = &v["result"][id];
            let title = clean_title(&s(&r["title"])?)?;
            let article_id = |kind: &str| {
                r["articleids"].as_array().and_then(|a| a.iter().find(|x| x["idtype"] == kind)).and_then(|x| s(&x["value"]))
            };
            let mut links: Vec<LitLink> = Vec::new();
            if let Some(pmc) = article_id("pmc") {
                links.extend(link("pdf", Some(format!("https://pmc.ncbi.nlm.nih.gov/articles/{pmc}/pdf/")), "PubMed Central", true));
            }
            links.extend(link("page", Some(format!("https://pubmed.ncbi.nlm.nih.gov/{id}/")), "PubMed", true));
            Some(LitHit {
                title,
                authors: r["authors"].as_array().map(|a| a.iter().filter_map(|x| s(&x["name"])).collect()).unwrap_or_default(),
                year: year_of(&r["pubdate"]),
                venue: s(&r["fulljournalname"]).or_else(|| s(&r["source"])),
                doi: article_id("doi").and_then(|d| clean_doi(&d)),
                cited_by: None,
                sources: vec!["PubMed"],
                links,
            })
        })
        .collect()
}

pub(crate) fn parse_ieee(v: &Value) -> Vec<LitHit> {
    let empty = vec![];
    v["articles"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|a| {
            let title = clean_title(&s(&a["title"])?)?;
            let open = a["access_type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("open_access") || t.eq_ignore_ascii_case("ephemera"));
            let mut links: Vec<LitLink> = Vec::new();
            links.extend(link("pdf", s(&a["pdf_url"]), "IEEE Xplore", open));
            links.extend(link("page", s(&a["html_url"]).or_else(|| s(&a["abstract_url"])), "IEEE Xplore", open));
            Some(LitHit {
                title,
                authors: a["authors"]["authors"].as_array().map(|x| x.iter().filter_map(|p| s(&p["full_name"])).collect()).unwrap_or_default(),
                year: year_of(&a["publication_year"]),
                venue: s(&a["publication_title"]),
                doi: s(&a["doi"]).and_then(|d| clean_doi(&d)),
                cited_by: a["citing_paper_count"].as_i64(),
                sources: vec!["IEEE Xplore"],
                links,
            })
        })
        .collect()
}

pub(crate) fn parse_sciencedirect(v: &Value) -> Vec<LitHit> {
    let empty = vec![];
    v["search-results"]["entry"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|e| {
            let title = clean_title(&s(&e["dc:title"])?)?;
            let open = matches!(&e["openaccess"], Value::Bool(true)) || e["openaccess"] == "1" || e["openaccess"] == "true";
            let page = e["link"].as_array().and_then(|l| l.iter().find(|x| x["@ref"] == "scidir")).and_then(|x| s(&x["@href"]));
            let authors = match &e["authors"]["author"] {
                Value::Array(a) => a.iter().filter_map(|x| s(&x["$"]).or_else(|| s(x))).collect(),
                other => s(&other["$"]).or_else(|| s(other)).into_iter().collect(),
            };
            Some(LitHit {
                title,
                authors,
                year: year_of(&e["prism:coverDate"]),
                venue: s(&e["prism:publicationName"]),
                doi: s(&e["prism:doi"]).and_then(|d| clean_doi(&d)),
                cited_by: None,
                sources: vec!["ScienceDirect"],
                links: link("page", page, "ScienceDirect", open).into_iter().collect(),
            })
        })
        .collect()
}

/// One list: the same DOI is one paper (sources, links and missing fields joined), ranked by
/// how high and in how many sources it came up. Papers without a DOI stay as they are.
pub(crate) fn merge(lists: Vec<Vec<LitHit>>, limit: usize) -> Vec<LitHit> {
    let mut out: Vec<(LitHit, f64)> = Vec::new();
    let mut by_doi: HashMap<String, usize> = HashMap::new();
    for list in lists {
        for (rank, h) in list.into_iter().enumerate() {
            let score = 1.0 / (rank as f64 + 1.0);
            match h.doi.as_ref().and_then(|d| by_doi.get(d)).copied() {
                Some(i) => {
                    let (have, sc) = &mut out[i];
                    *sc += score;
                    for src in h.sources {
                        if !have.sources.contains(&src) {
                            have.sources.push(src);
                        }
                    }
                    for l in h.links {
                        if !have.links.iter().any(|x| x.url == l.url) {
                            have.links.push(l);
                        }
                    }
                    if have.authors.is_empty() {
                        have.authors = h.authors;
                    }
                    have.year = have.year.or(h.year);
                    have.venue = have.venue.take().or(h.venue);
                    have.cited_by = have.cited_by.max(h.cited_by);
                }
                None => {
                    if let Some(d) = &h.doi {
                        by_doi.insert(d.clone(), out.len());
                    }
                    out.push((h, score));
                }
            }
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut hits: Vec<LitHit> = out.into_iter().map(|(h, _)| h).take(limit).collect();
    for h in &mut hits {
        // A DOI always resolves to the publisher's page; open PDFs first.
        if let Some(d) = &h.doi
            && !h.links.iter().any(|l| l.kind == "page" && l.via == "出版方")
        {
            h.links.push(LitLink { kind: "page", url: format!("https://doi.org/{d}"), via: "出版方", open: false });
        }
        h.links.sort_by_key(|l| (l.kind != "pdf", !l.open));
    }
    hits
}

// ------------------------------------------------------------------ the sources (fetch)

async fn get_json(client: &Client, url: Url, headers: &[(&str, &str)]) -> Result<Value> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    // Errors drop the URL: IEEE, PubMed and OpenAlex keys travel in the query string.
    let resp = req.send().await.map_err(|e| Error::Other(e.without_url().to_string()))?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| Error::Other(e.without_url().to_string()))?;
    if !status.is_success() {
        return Err(Error::Other(format!("HTTP {}", status.as_u16())));
    }
    serde_json::from_str(&body).map_err(|e| Error::Other(format!("bad JSON: {e}")))
}

fn url(base: &str, params: &[(&str, String)]) -> Result<Url> {
    Url::parse_with_params(base, params).map_err(|e| Error::Other(e.to_string()))
}

async fn s2(c: &Client, q: &LitQuery, key: Option<&str>) -> Result<Vec<LitHit>> {
    let mut p = vec![
        ("query", q.query.clone()),
        ("limit", PER_SOURCE.to_string()),
        ("fields", "title,authors,year,venue,externalIds,openAccessPdf,url,citationCount".into()),
    ];
    if q.year_from.is_some() || q.year_to.is_some() {
        p.push(("year", format!("{}-{}", q.year_from.map(|y| y.to_string()).unwrap_or_default(), q.year_to.map(|y| y.to_string()).unwrap_or_default())));
    }
    let h: Vec<(&str, &str)> = key.map(|k| vec![("x-api-key", k)]).unwrap_or_default();
    Ok(parse_s2(&get_json(c, url("https://api.semanticscholar.org/graph/v1/paper/search", &p)?, &h).await?))
}

async fn openalex(c: &Client, q: &LitQuery, key: Option<&str>) -> Result<Vec<LitHit>> {
    let mut p = vec![("search", q.query.clone()), ("per_page", PER_SOURCE.to_string())];
    if let Some(k) = key {
        p.push(("api_key", k.to_string()));
    }
    let mut f = Vec::new();
    if let Some(y) = q.year_from {
        f.push(format!("from_publication_date:{y}-01-01"));
    }
    if let Some(y) = q.year_to {
        f.push(format!("to_publication_date:{y}-12-31"));
    }
    if !f.is_empty() {
        p.push(("filter", f.join(",")));
    }
    Ok(parse_openalex(&get_json(c, url("https://api.openalex.org/works", &p)?, &[]).await?))
}

async fn pubmed(c: &Client, q: &LitQuery, key: Option<&str>) -> Result<Vec<LitHit>> {
    let mut p = vec![("db", "pubmed".to_string()), ("term", q.query.clone()), ("retmode", "json".into()), ("retmax", PER_SOURCE.to_string()), ("sort", "relevance".into())];
    if q.year_from.is_some() || q.year_to.is_some() {
        p.push(("datetype", "pdat".into()));
        p.push(("mindate", q.year_from.unwrap_or(1800).to_string()));
        p.push(("maxdate", q.year_to.unwrap_or(3000).to_string()));
    }
    if let Some(k) = key {
        p.push(("api_key", k.to_string()));
    }
    let found = get_json(c, url("https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esearch.fcgi", &p)?, &[]).await?;
    let ids: Vec<String> = found["esearchresult"]["idlist"].as_array().map(|a| a.iter().filter_map(s).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut p = vec![("db", "pubmed".to_string()), ("id", ids.join(",")), ("retmode", "json".into())];
    if let Some(k) = key {
        p.push(("api_key", k.to_string()));
    }
    let sum = get_json(c, url("https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esummary.fcgi", &p)?, &[]).await?;
    Ok(parse_pubmed(&sum, &ids))
}

async fn ieee(c: &Client, q: &LitQuery, key: &str) -> Result<Vec<LitHit>> {
    let mut p = vec![("querytext", q.query.clone()), ("max_records", PER_SOURCE.to_string()), ("apikey", key.to_string())];
    if let Some(y) = q.year_from {
        p.push(("start_year", y.to_string()));
    }
    if let Some(y) = q.year_to {
        p.push(("end_year", y.to_string()));
    }
    Ok(parse_ieee(&get_json(c, url("https://ieeexploreapi.ieee.org/api/v1/search/articles", &p)?, &[]).await?))
}

async fn sciencedirect(c: &Client, q: &LitQuery, key: &str) -> Result<Vec<LitHit>> {
    let mut p = vec![("query", q.query.clone()), ("count", PER_SOURCE.to_string())];
    if q.year_from.is_some() || q.year_to.is_some() {
        p.push(("date", format!("{}-{}", q.year_from.unwrap_or(1800), q.year_to.unwrap_or(3000))));
    }
    let h = [("X-ELS-APIKey", key), ("Accept", "application/json")];
    Ok(parse_sciencedirect(&get_json(c, url("https://api.elsevier.com/content/search/sciencedirect", &p)?, &h).await?))
}

type Fut<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<LitHit>>> + Send + 'a>>;

fn client() -> Result<Client> {
    Client::builder().timeout(TIMEOUT).user_agent(concat!("paperca/", env!("CARGO_PKG_VERSION"))).build().map_err(|e| Error::Other(e.to_string()))
}

/// The sources to ask, by key id and name: the keyless ones always, the keyed ones when there
/// is a key.
fn sources<'a>(c: &'a Client, q: &'a LitQuery, keys: &'a LitKeys) -> Vec<(&'static str, &'static str, Fut<'a>)> {
    let mut jobs: Vec<(&'static str, &'static str, Fut<'a>)> = vec![
        ("semantic-scholar", "Semantic Scholar", Box::pin(s2(c, q, keys.semantic_scholar.as_deref()))),
        ("openalex", "OpenAlex", Box::pin(openalex(c, q, keys.openalex.as_deref()))),
        ("pubmed", "PubMed", Box::pin(pubmed(c, q, keys.pubmed.as_deref()))),
    ];
    if let Some(k) = keys.ieee.as_deref() {
        jobs.push(("ieee", "IEEE Xplore", Box::pin(ieee(c, q, k))));
    }
    if let Some(k) = keys.elsevier.as_deref() {
        jobs.push(("elsevier", "ScienceDirect", Box::pin(sciencedirect(c, q, k))));
    }
    jobs
}

/// Ask one source (by key id) a fixed question with these keys: how many hits came back.
/// For checking a key in the settings.
pub async fn probe_source(id: &str, keys: &LitKeys) -> Result<usize> {
    let c = client()?;
    let q = LitQuery { query: "electron microscopy".into(), limit: 5, ..Default::default() };
    let job = sources(&c, &q, keys).into_iter().find(|j| j.0 == id).ok_or_else(|| Error::Other(format!("no key for {id}")))?;
    Ok(job.2.await?.len())
}

/// Search every source at once and merge (see the module doc).
pub async fn search_literature(q: &LitQuery, keys: &LitKeys) -> Result<LitResult> {
    if q.query.trim().is_empty() {
        return Err(Error::Other("empty query".into()));
    }
    let c = client()?;
    let jobs: Vec<(&'static str, Fut<'_>)> = sources(&c, q, keys).into_iter().map(|(_, n, f)| (n, f)).collect();
    let names: Vec<&'static str> = jobs.iter().map(|j| j.0).collect();
    let results = join_all(jobs.into_iter().map(|(_, f)| f)).await;
    let mut out = LitResult::default();
    let mut lists = Vec::new();
    for (name, r) in names.into_iter().zip(results) {
        match r {
            Ok(list) => {
                out.counts.push((name, list.len()));
                lists.push(list);
            }
            Err(e) => out.errors.push((name, e.to_string())),
        }
    }
    out.hits = merge(lists, q.limit.clamp(1, 40));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sources_parse_and_merge_by_doi() {
        let s2 = parse_s2(&json!({"data": [{
            "title": "DeepSeek-R1", "year": 2025, "venue": "arXiv", "citationCount": 900,
            "authors": [{"name": "DeepSeek-AI"}], "url": "https://www.semanticscholar.org/paper/x",
            "externalIds": {"DOI": "10.48550/arXiv.2501.12948", "ArXiv": "2501.12948"},
            "openAccessPdf": {"url": "https://arxiv.org/pdf/2501.12948"}
        }]}));
        let oa = parse_openalex(&json!({"results": [{
            "display_name": "DeepSeek-R1", "publication_year": 2025, "doi": "https://doi.org/10.48550/arxiv.2501.12948",
            "authorships": [{"author": {"display_name": "Daya Guo"}}], "cited_by_count": 1000,
            "open_access": {"is_oa": true}, "best_oa_location": {"pdf_url": "https://arxiv.org/pdf/2501.12948v1"},
            "primary_location": {"landing_page_url": "https://arxiv.org/abs/2501.12948", "source": {"display_name": "arXiv"}}
        }]}));
        let pm = parse_pubmed(
            &json!({"result": {"1": {"title": "Cryo-ET of cells.", "pubdate": "2023 Jan", "fulljournalname": "Nature",
                "authors": [{"name": "Li X"}], "articleids": [{"idtype": "doi", "value": "10.1/AB"}, {"idtype": "pmc", "value": "PMC99"}]}}}),
            &["1".into()],
        );
        assert_eq!(pm[0].title, "Cryo-ET of cells");
        assert_eq!(pm[0].links[0].url, "https://pmc.ncbi.nlm.nih.gov/articles/PMC99/pdf/");
        let hits = merge(vec![s2, oa, pm], 10);
        assert_eq!(hits.len(), 2, "the same DOI from two sources is one paper");
        let r1 = &hits[0];
        assert_eq!(r1.sources, ["Semantic Scholar", "OpenAlex"]);
        assert_eq!(r1.cited_by, Some(1000));
        assert!(r1.links[0].kind == "pdf" && r1.links[0].open);
        assert!(r1.links.iter().any(|l| l.url == "https://arxiv.org/abs/2501.12948"));
    }

    #[test]
    fn titles_lose_markup_and_the_closing_stop() {
        assert_eq!(clean_title("Plunge freezing <ce:italic>in situ</ce:italic>.").as_deref(), Some("Plunge freezing in situ"));
        assert_eq!(clean_title("  <i></i> "), None);
    }

    #[test]
    fn ieee_and_sciencedirect_shapes() {
        let ie = parse_ieee(&json!({"articles": [{"title": "T", "doi": "10.1109/X", "publication_year": "2021", "access_type": "LOCKED",
            "pdf_url": "https://ieeexplore.ieee.org/stamp/stamp.jsp?arnumber=1", "html_url": "https://ieeexplore.ieee.org/document/1/",
            "authors": {"authors": [{"full_name": "A B"}]}}]}));
        assert_eq!((ie[0].year, ie[0].links[0].open, ie[0].authors[0].as_str()), (Some(2021), false, "A B"));
        let sd = parse_sciencedirect(&json!({"search-results": {"entry": [{"dc:title": "U", "prism:doi": "10.1016/J",
            "prism:coverDate": "2020-05-01", "openaccess": false, "authors": {"author": [{"$": "C D"}]},
            "link": [{"@ref": "scidir", "@href": "https://www.sciencedirect.com/science/article/pii/S1"}]}]}}));
        assert_eq!((sd[0].year, sd[0].authors[0].as_str(), sd[0].links[0].via), (Some(2020), "C D", "ScienceDirect"));
    }
}
