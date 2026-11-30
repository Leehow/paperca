//! Minimal XMP packet reading. XMP streams are normally stored uncompressed, so
//! we scan the raw bytes for the `<?xpacket` envelope instead of loading the
//! document a second time. Compressed XMP is simply not seen.

use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Default, Clone)]
pub(crate) struct Xmp {
    pub raw: String,
    pub title: Option<String>,
    pub creators: Vec<String>,
    pub description: Option<String>,
    pub doi: Option<String>,
}

static PACKET: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?s-u)<\?xpacket begin.*?<\?xpacket end[^>]*\?>").unwrap()
});
static DOI_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<(?:prism|pdfx|crossmark|xmp):(?:doi|DOI)[^>]*>\s*([^<]+?)\s*</").unwrap()
});
static LI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<rdf:li[^>]*>(.*?)</rdf:li>").unwrap());

fn first_li(raw: &str, tag: &str) -> Vec<String> {
    let re = Regex::new(&format!(r"(?s)<{tag}[ >].*?</{tag}>")).unwrap();
    re.find(raw)
        .map(|m| {
            LI.captures_iter(m.as_str())
                .map(|c| unescape(c[1].trim()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub(crate) fn parse(file: &[u8]) -> Option<Xmp> {
    let mut raw = String::new();
    for m in PACKET.find_iter(file).take(4) {
        raw.push_str(&String::from_utf8_lossy(m.as_bytes()));
        raw.push('\n');
    }
    if raw.is_empty() {
        return None;
    }
    let title = first_li(&raw, "dc:title").into_iter().next();
    let creators = first_li(&raw, "dc:creator");
    let description = first_li(&raw, "dc:description").into_iter().next();
    let doi = DOI_TAG.captures(&raw).map(|c| unescape(&c[1]));
    Some(Xmp { raw, title, creators, description, doi })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_packet() {
        let x = br#"junk<?xpacket begin="" id="W5M0"?><x:xmpmeta><rdf:RDF>
<dc:title><rdf:Alt><rdf:li xml:lang="x-default">A &amp; B</rdf:li></rdf:Alt></dc:title>
<dc:creator><rdf:Seq><rdf:li>Ann</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator>
<prism:doi>10.1038/nature05994</prism:doi></rdf:RDF></x:xmpmeta><?xpacket end="w"?>tail"#;
        let p = parse(x).unwrap();
        assert_eq!(p.title.as_deref(), Some("A & B"));
        assert_eq!(p.creators, vec!["Ann", "Bob"]);
        assert_eq!(p.doi.as_deref(), Some("10.1038/nature05994"));
        assert!(parse(b"no packet").is_none());
    }
}
