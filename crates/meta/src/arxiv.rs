//! arXiv API (Atom feed).

use crate::http::{Http, Service};
use crate::text::{author_from_display, collapse_ws, non_empty, year_of};
use crate::{Error, Result, normalize_doi};
use paperca_store::WorkMeta;
use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Debug, Clone, PartialEq)]
pub struct ArxivRecord {
    pub meta: WorkMeta,
    /// Journal DOI the authors registered for the published version (`arxiv:doi`).
    pub published_doi: Option<String>,
    pub journal_ref: Option<String>,
    pub version: Option<String>,
}

pub async fn fetch(http: &Http, arxiv_id: &str) -> Result<Option<ArxivRecord>> {
    let url = format!(
        "{}?id_list={}&max_results=1",
        http.config().endpoints.arxiv,
        arxiv_id.trim()
    );
    match http.get(Service::Arxiv, &url).await? {
        Some(body) => parse_feed(&body),
        None => Ok(None),
    }
}

/// Split `1706.03762v7` / `hep-th/9901001v2` into (id, Some("7")).
pub fn split_version(id: &str) -> (String, Option<String>) {
    if let Some(pos) = id.rfind('v') {
        let ver = &id[pos + 1..];
        if !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) {
            return (id[..pos].to_string(), Some(ver.to_string()));
        }
    }
    (id.to_string(), None)
}

pub fn parse_feed(xml: &str) -> Result<Option<ArxivRecord>> {
    let mut reader = Reader::from_str(xml);
    let mut in_entry = false;
    let mut in_author = false;
    let mut cur: Option<String> = None; // current text-bearing element
    let mut buf = String::new();

    let (mut id, mut title, mut summary, mut published) = (None, None, None, None);
    let (mut doi, mut journal_ref) = (None, None);
    let mut authors: Vec<String> = Vec::new();

    loop {
        match reader.read_event().map_err(|e| Error::Xml(e.to_string()))? {
            Event::Start(e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                match name.as_str() {
                    "entry" => in_entry = true,
                    "author" if in_entry => in_author = true,
                    "id" | "title" | "summary" | "published" | "arxiv:doi"
                    | "arxiv:journal_ref"
                        if in_entry =>
                    {
                        cur = Some(name);
                        buf.clear();
                    }
                    "name" if in_author => {
                        cur = Some(name);
                        buf.clear();
                    }
                    _ => {}
                }
            }
            Event::Text(t) if cur.is_some() => {
                buf.push_str(&t.decode().map_err(|e| Error::Xml(e.to_string()))?);
            }
            Event::CData(t) if cur.is_some() => {
                buf.push_str(&String::from_utf8_lossy(&t));
            }
            Event::GeneralRef(r) if cur.is_some() => {
                let name = r.decode().map_err(|e| Error::Xml(e.to_string()))?;
                match name.as_ref() {
                    "amp" => buf.push('&'),
                    "lt" => buf.push('<'),
                    "gt" => buf.push('>'),
                    "quot" => buf.push('"'),
                    "apos" => buf.push('\''),
                    other => {
                        if let Ok(Some(c)) = r.resolve_char_ref() {
                            buf.push(c);
                        } else {
                            buf.push_str(&format!("&{other};"));
                        }
                    }
                }
            }
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if cur.as_deref() == Some(name.as_str()) {
                    let text = collapse_ws(&buf);
                    match name.as_str() {
                        "id" => id = non_empty(text),
                        "title" => title = non_empty(text),
                        "summary" => summary = non_empty(text),
                        "published" => published = non_empty(text),
                        "arxiv:doi" => doi = non_empty(text),
                        "arxiv:journal_ref" => journal_ref = non_empty(text),
                        "name" => authors.extend(non_empty(text)),
                        _ => {}
                    }
                    cur = None;
                }
                match name.as_str() {
                    "author" => in_author = false,
                    "entry" => break,
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    // The error feed also contains an <entry>, but its id has no "/abs/".
    let Some(id) = id else { return Ok(None) };
    let Some((_, raw)) = id.split_once("/abs/") else {
        return Ok(None);
    };
    let (arxiv_id, version) = split_version(raw);

    Ok(Some(ArxivRecord {
        meta: WorkMeta {
            title,
            authors: authors
                .iter()
                .map(|n| author_from_display(n, None))
                .collect(),
            year: published.as_deref().and_then(year_of),
            date: published
                .as_deref()
                .and_then(|p| p.get(..10))
                .map(str::to_string),
            venue: journal_ref.clone().or_else(|| Some("arXiv".into())),
            arxiv_id: Some(arxiv_id),
            abstract_text: summary,
            work_type: Some("preprint".into()),
            ..Default::default()
        },
        published_doi: doi.map(|d| normalize_doi(&d)),
        journal_ref,
        version,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_attention_fixture() {
        let r = parse_feed(include_str!("../tests/fixtures/arxiv_1706.03762.xml"))
            .unwrap()
            .unwrap();
        assert_eq!(r.meta.title.as_deref(), Some("Attention Is All You Need"));
        assert_eq!(r.meta.arxiv_id.as_deref(), Some("1706.03762"));
        assert_eq!(r.version.as_deref(), Some("7"));
        assert_eq!(r.meta.authors.len(), 8);
        assert_eq!(r.meta.authors[0].family.as_deref(), Some("Vaswani"));
        assert_eq!(r.meta.year, Some(2017));
        assert_eq!(r.meta.date.as_deref(), Some("2017-06-12"));
        assert_eq!(
            r.meta.abstract_text.as_deref(),
            Some("Synthetic abstract for parser tests. It wraps across lines and contains an & entity.")
        );
    }

    #[test]
    fn error_feed_and_entities() {
        let err = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>http://arxiv.org/api/errors#x</id><title>Error</title></entry></feed>"#;
        assert!(parse_feed(err).unwrap().is_none());
        let ent = r#"<feed><entry><id>http://arxiv.org/abs/hep-th/9901001v2</id><title>A &amp; B
  c</title><published>1999-01-01T00:00:00Z</published><author><name>Ann Lee</name></author></entry></feed>"#;
        let r = parse_feed(ent).unwrap().unwrap();
        assert_eq!(r.meta.title.as_deref(), Some("A & B c"));
        assert_eq!(r.meta.arxiv_id.as_deref(), Some("hep-th/9901001"));
    }

    #[test]
    fn versions() {
        assert_eq!(
            split_version("1706.03762v7"),
            ("1706.03762".into(), Some("7".into()))
        );
        assert_eq!(split_version("1706.03762"), ("1706.03762".into(), None));
    }
}
