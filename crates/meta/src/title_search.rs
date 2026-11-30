//! DESIGN §6.5 row 4: a PDF with no identifier, whose title an LLM read off its first pages,
//! looked up by title in OpenAlex, then Crossref. A candidate is accepted only when it is the
//! same title (string similarity), the year agrees within a year when both are known, and the
//! first author's family name is the same. The accepted record is then resolved by its DOI and
//! verified against the PDF text exactly like identifier resolution; field provenance is
//! labelled `openalex_title` / `crossref_title` so it is clear the link came from a title match.

use crate::http::Http;
use crate::resolver::{MetaInput, Parts, Resolved, Resolver, Stats, merge, soft};
use crate::verify::{title_similarity, tokens};
use crate::{Result, crossref, openalex};
use paperca_store::{Author, WorkMeta};

/// Minimum title similarity (normalised edit distance) between the query and a record.
pub const TITLE_SEARCH_ACCEPT: f64 = 0.92;
/// Allowed difference between the query year and the record year (preprint vs. print).
pub const TITLE_SEARCH_YEAR_SLACK: i32 = 1;

/// What the PDF says about itself, as read by the LLM and checked against the text.
#[derive(Debug, Clone, Default)]
pub struct TitleQuery {
    /// Title in Latin script (the printed title, or the printed English title).
    pub title: String,
    /// First author as printed ("Ashish Vaswani", "Vaswani, A.").
    pub first_author: Option<String>,
    pub year: Option<i32>,
    /// The PDF text the title was read from (used to verify the record's own title).
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleSource {
    OpenAlex,
    Crossref,
}

impl TitleSource {
    /// The `field_provenance.source` label for fields found this way.
    pub fn provenance(self) -> &'static str {
        match self {
            TitleSource::OpenAlex => "openalex_title",
            TitleSource::Crossref => "crossref_title",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TitleMatch {
    pub resolved: Resolved,
    pub source: TitleSource,
    /// Title similarity of the accepted candidate, 0..=1.
    pub similarity: f64,
}

/// Lowercased alphanumeric key (`Al‐Amoudi` -> `alamoudi`).
fn key(s: &str) -> String {
    tokens(s).concat()
}

/// Whether `author`'s family name is one of the name parts of `printed` (a run of consecutive
/// tokens, so `Al-Amoudi` matches `Ashraf Al-Amoudi` and `AL AMOUDI, A.`).
pub fn first_author_matches(printed: &str, author: &Author) -> bool {
    let family = match author.family.as_deref() {
        Some(f) => key(f),
        None => return false,
    };
    if family.is_empty() {
        return false;
    }
    let t = tokens(printed);
    (0..t.len()).any(|i| (i + 1..=t.len()).any(|j| t[i..j].concat() == family))
}

/// Why `cand` is not the work `q` describes, or `Ok(similarity)`.
pub fn check_candidate(q: &TitleQuery, cand: &WorkMeta) -> std::result::Result<f64, &'static str> {
    let title = cand.title.as_deref().ok_or("record has no title")?;
    let sim = title_similarity(&q.title, title);
    if sim < TITLE_SEARCH_ACCEPT {
        return Err("title differs");
    }
    if let (Some(a), Some(b)) = (q.year, cand.year)
        && (a - b).abs() > TITLE_SEARCH_YEAR_SLACK
    {
        return Err("year differs");
    }
    let printed = q.first_author.as_deref().ok_or("no first author to compare")?;
    let first = cand.authors.first().ok_or("record has no authors")?;
    if !first_author_matches(printed, first) {
        return Err("first author differs");
    }
    Ok(sim)
}

/// The best acceptable candidate, if any.
pub fn best_candidate(q: &TitleQuery, cands: Vec<WorkMeta>) -> Option<(WorkMeta, f64)> {
    cands
        .into_iter()
        .filter_map(|c| check_candidate(q, &c).ok().map(|s| (c, s)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Relabel the merged provenance: Crossref / OpenAlex fields reached through a title match.
fn relabel(r: &mut Resolved) {
    for p in &mut r.provenance {
        p.source = match p.source.as_str() {
            "crossref" => TitleSource::Crossref.provenance().to_string(),
            "openalex" => TitleSource::OpenAlex.provenance().to_string(),
            other => other.to_string(),
        };
    }
}

async fn search(http: &Http, source: TitleSource, title: &str) -> Result<Option<Vec<WorkMeta>>> {
    let v = match source {
        TitleSource::OpenAlex => openalex::search_title(http, title).await?,
        TitleSource::Crossref => crossref::search_title(http, title).await?,
    };
    Ok(Some(v))
}

impl Resolver {
    /// Look the work up by title (OpenAlex, then Crossref). `Ok(None)`: no acceptable record.
    /// `Err`: every search failed (network), so "no record" could not be established.
    pub async fn resolve_by_title(&self, q: &TitleQuery) -> Result<Option<TitleMatch>> {
        let mut st = Stats::default();
        let mut answered = false;
        for source in [TitleSource::OpenAlex, TitleSource::Crossref] {
            let what = source.provenance();
            let Some(cands) = soft(&mut st, what, search(self.http(), source, &q.title).await) else {
                continue;
            };
            answered = true;
            let Some((cand, similarity)) = best_candidate(q, cands) else { continue };
            let mut parts = match cand.doi.as_deref() {
                Some(doi) => self.fetch_doi(&mut st, doi).await,
                None => Parts::default(),
            };
            if parts.is_empty() {
                match source {
                    TitleSource::OpenAlex => parts.openalex = Some(cand.clone()),
                    TitleSource::Crossref => parts.crossref = Some(cand.clone()),
                }
            }
            let input = MetaInput { head_text: q.text.clone(), ..Default::default() };
            let attempt = self.judge(&input, parts, cand.doi.clone());
            let mut resolved = merge(attempt);
            // The search hit can carry a wrong DOI (an OpenAlex record merged with another
            // work): what that DOI resolves to must still be the work we searched for.
            // Otherwise keep the search hit alone, without its DOI.
            let same = resolved.meta.title.as_deref().is_some_and(|t| title_similarity(&q.title, t) >= TITLE_SEARCH_ACCEPT);
            if !same {
                let mut hit = cand.clone();
                hit.doi = None;
                let mut parts = Parts::default();
                match source {
                    TitleSource::OpenAlex => parts.openalex = Some(hit),
                    TitleSource::Crossref => parts.crossref = Some(hit),
                }
                resolved = merge(self.judge(&input, parts, None));
            }
            relabel(&mut resolved);
            return Ok(Some(TitleMatch { resolved, source, similarity }));
        }
        match (answered, st.first_error.take()) {
            (false, Some(e)) => Err(e),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::MetaConfig;

    fn q() -> TitleQuery {
        TitleQuery {
            title: "The molecular architecture of cadherins in native epidermal desmosomes".into(),
            first_author: Some("Ashraf Al-Amoudi".into()),
            year: Some(2007),
            text: "Nature 450, 832-837\nThe molecular architecture of cadherins in native epidermal \
                   desmosomes\nAshraf Al-Amoudi, Daniel Castaño-Díez"
                .into(),
        }
    }

    fn oa() -> Vec<WorkMeta> {
        openalex::parse_search(include_str!("../tests/fixtures/openalex_search_cadherins.json")).unwrap()
    }

    #[test]
    fn accepts_same_title_year_and_first_author() {
        let (m, sim) = best_candidate(&q(), oa()).unwrap();
        assert_eq!(m.doi.as_deref(), Some("10.1038/nature05994"));
        assert!(sim >= 0.99);
        let cr = crossref::parse_search(include_str!("../tests/fixtures/crossref_search_cadherins.json")).unwrap();
        assert_eq!(best_candidate(&q(), cr).unwrap().0.doi.as_deref(), Some("10.1038/nature05994"));
        // a year one off (preprint vs. print) is fine; no year on our side is fine
        assert!(best_candidate(&TitleQuery { year: Some(2008), ..q() }, oa()).is_some());
        assert!(best_candidate(&TitleQuery { year: None, ..q() }, oa()).is_some());
    }

    #[test]
    fn rejects_on_title_year_or_author() {
        let rec = &oa()[1];
        let near = TitleQuery { title: "The molecular architecture of cadherins in desmosomes".into(), ..q() };
        assert_eq!(check_candidate(&near, rec), Err("title differs"));
        assert_eq!(check_candidate(&TitleQuery { year: Some(2010), ..q() }, rec), Err("year differs"));
        let other = TitleQuery { first_author: Some("Wei Zhang".into()), ..q() };
        assert_eq!(check_candidate(&other, rec), Err("first author differs"));
        assert_eq!(check_candidate(&TitleQuery { first_author: None, ..q() }, rec), Err("no first author to compare"));
        assert!(best_candidate(&other, oa()).is_none());
    }

    #[test]
    fn family_name_matching() {
        let a = |f: &str| Author { family: Some(f.into()), given: None, orcid: None };
        assert!(first_author_matches("Ashraf Al-Amoudi", &a("Al‐Amoudi")));
        assert!(first_author_matches("AL-AMOUDI, A.", &a("Al-Amoudi")));
        assert!(first_author_matches("Vaswani, Ashish", &a("Vaswani")));
        assert!(first_author_matches("A. Vaswani*", &a("Vaswani")));
        assert!(!first_author_matches("Ashish Vaswani", &a("Shazeer")));
        // a family name hidden inside another word is not a match
        assert!(!first_author_matches("Robin Williams", &a("Li")));
        assert!(!first_author_matches("Robin Williams", &Author::default()));
    }

    #[test]
    fn merged_record_is_relabelled_and_verified_against_the_text() {
        let r = Resolver::with_http(Http::new(MetaConfig::new(std::env::temp_dir())).unwrap());
        let (cand, _) = best_candidate(&q(), oa()).unwrap();
        let parts = Parts { openalex: Some(cand.clone()), ..Default::default() };
        let input = MetaInput { head_text: q().text, ..Default::default() };
        let mut res = merge(r.judge(&input, parts, cand.doi.clone()));
        relabel(&mut res);
        assert!(res.verified);
        assert!(res.provenance.iter().all(|p| p.source == "openalex_title"), "{:?}", res.provenance);
        assert_eq!(res.meta.authors[0].orcid.as_deref(), Some("0000-0002-3349-1948"));
        // the record's title is not in the text: kept, but not verified
        let input = MetaInput { head_text: "Some other text entirely, nothing about cadherins here at all".into(), ..Default::default() };
        let parts = Parts { openalex: Some(cand.clone()), ..Default::default() };
        assert!(!merge(r.judge(&input, parts, cand.doi)).verified);
    }

    #[tokio::test]
    async fn resolves_over_http_from_canned_responses() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let oa_search = include_str!("../tests/fixtures/openalex_search_cadherins.json");
        let cr_doi = include_str!("../tests/fixtures/crossref_nature05994.json");
        let oa_doi = include_str!("../tests/fixtures/openalex_nature05994.json");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else { return };
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = if path.starts_with("/oa/works?search=") {
                    oa_search
                } else if path.starts_with("/oa/works/doi:") {
                    oa_doi
                } else if path.starts_with("/cr/works/10.1038") {
                    cr_doi
                } else {
                    ""
                };
                let resp = if body.is_empty() {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string()
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                };
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        });
        let dir = std::env::temp_dir().join(format!("paperca-meta-title-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = MetaConfig::new(&dir);
        cfg.endpoints.openalex = format!("{base}/oa");
        cfg.endpoints.crossref = format!("{base}/cr");
        cfg.min_interval_override = Some(std::time::Duration::from_millis(1));
        let r = Resolver::new(cfg).unwrap();
        let m = r.resolve_by_title(&q()).await.unwrap().unwrap();
        assert_eq!(m.source, TitleSource::OpenAlex);
        assert_eq!(m.resolved.meta.doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(m.resolved.meta.volume.as_deref(), Some("450"));
        let src = |f: &str| m.resolved.provenance.iter().find(|p| p.field == f).map(|p| p.source.as_str());
        assert_eq!(src("title"), Some("crossref_title"));
        assert_eq!(src("cited_by_count"), Some("openalex_title"));
        assert!(m.resolved.verified);
        // nobody by that name: no match (Crossref answers 404 = no candidates)
        let none = TitleQuery { first_author: Some("Wei Zhang".into()), ..q() };
        assert!(r.resolve_by_title(&none).await.unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
