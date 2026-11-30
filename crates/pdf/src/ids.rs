//! Deterministic identifier extraction: DOI, arXiv, PMID, PMCID, NIHMS, bioRxiv, ISBN.
//!
//! Everything here is *format* parsing of well-defined identifier syntaxes and
//! URL shapes. Whether an identifier actually belongs to the document is
//! verified downstream against Crossref/OpenAlex/arXiv, not here.
//!
//! Ranking: candidates are ordered by source reliability (`Xmp`, `Url`,
//! `FileName`, `Text`) and, within a source, by position (earlier first — the
//! paper's own DOI is printed before its reference list).

use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

/// Where an identifier was found. The derived order is the reliability rank
/// (most reliable first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum IdSource {
    Xmp,
    Url,
    FileName,
    Text,
}

/// Normalized identifiers, each list sorted best-first and de-duplicated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Identifiers {
    /// Lowercased DOIs (without `doi:` / resolver prefix).
    pub dois: Vec<(String, IdSource)>,
    /// arXiv ids without version, e.g. `2301.12345` or `hep-th/9901001`.
    pub arxiv: Vec<(String, IdSource)>,
    /// Digits only.
    pub pmid: Vec<(String, IdSource)>,
    /// `PMC` + digits.
    pub pmcid: Vec<(String, IdSource)>,
    /// NIH manuscript ids as `NIHMS<digits>` (not resolvable to a DOI directly).
    pub nihms: Vec<(String, IdSource)>,
    /// bioRxiv/medRxiv DOIs (`10.1101/...`) recognised from their URL or file
    /// name shape. These also appear in `dois`.
    pub biorxiv_doi: Vec<(String, IdSource)>,
    /// ISBN-13s (ISBN-10s converted), digits only, checksum-valid. In text they must follow an
    /// `ISBN` label; in a file name a bare 978/979 number is enough.
    pub isbn: Vec<(String, IdSource)>,
}

impl Identifiers {
    pub fn is_empty(&self) -> bool {
        self.dois.is_empty()
            && self.arxiv.is_empty()
            && self.pmid.is_empty()
            && self.pmcid.is_empty()
            && self.nihms.is_empty()
            && self.biorxiv_doi.is_empty()
            && self.isbn.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Doi,
    Arxiv,
    Pmid,
    Pmcid,
    Nihms,
    Biorxiv,
    Isbn,
}

struct Cand {
    kind: Kind,
    value: String,
    source: IdSource,
    pos: usize,
}

/// Find identifiers in `text` (e.g. first-page text), a download URL string
/// (`kMDItemWhereFroms`, may hold several URLs separated by whitespace) and
/// the file name.
pub fn find_identifiers(text: &str, where_from: Option<&str>, file_name: &str) -> Identifiers {
    find_identifiers_in(text, None, where_from, file_name)
}

/// Like [`find_identifiers`], additionally scanning XMP / Info-dictionary text
/// (`xmp`), whose hits get the highest-reliability source [`IdSource::Xmp`].
pub fn find_identifiers_in(
    text: &str,
    xmp: Option<&str>,
    where_from: Option<&str>,
    file_name: &str,
) -> Identifiers {
    let mut c = Vec::new();
    if let Some(x) = xmp {
        scan(x, IdSource::Xmp, &mut c);
    }
    if let Some(u) = where_from {
        scan(&percent_decode(u), IdSource::Url, &mut c);
    }
    scan_file_name(file_name, &mut c);
    scan(text, IdSource::Text, &mut c);
    finish(c)
}

fn finish(mut c: Vec<Cand>) -> Identifiers {
    c.sort_by(|a, b| (a.source, a.pos).cmp(&(b.source, b.pos)));
    let mut out = Identifiers::default();
    for cand in c {
        let list = match cand.kind {
            Kind::Doi => &mut out.dois,
            Kind::Arxiv => &mut out.arxiv,
            Kind::Pmid => &mut out.pmid,
            Kind::Pmcid => &mut out.pmcid,
            Kind::Nihms => &mut out.nihms,
            Kind::Biorxiv => &mut out.biorxiv_doi,
            Kind::Isbn => &mut out.isbn,
        };
        if !list.iter().any(|(v, _)| *v == cand.value) {
            list.push((cand.value, cand.source));
        }
    }
    // A DOI ending at a cut (`…biochem-`) whose repaired form was also found is the same id.
    let full: Vec<String> = out.dois.iter().map(|d| d.0.clone()).collect();
    out.dois.retain(|(v, _)| {
        !(v.ends_with(['-', '/']) && full.iter().any(|f| f.len() > v.len() && f.starts_with(v.as_str())))
    });
    out
}

// ---------------------------------------------------------------- regexes

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

// A DOI starts at `10.<registrant>/` at a token boundary and runs to whitespace.
re!(DOI, r#"(?i)(?:^|[^0-9a-z])(10\.[0-9]{4,9}/[^\s"<>]+)"#);
re!(
    ARXIV,
    r"(?i)(?:arxiv\.org/(?:abs|pdf|html)/|arxiv\s*[:/]\s*)(\d{4}\.\d{4,5}|[a-z][a-z\-]*(?:\.[a-z]{2})?/\d{7})"
);
re!(ARXIV_DOI, r"(?i)^10\.48550/arxiv\.(.+)$");
re!(
    BIORXIV_URL,
    r"(?i)(?:biorxiv|medrxiv)\.org/content/(?:early/\d{4}/\d{2}/\d{2}/|10\.1101/)?(\d{4}\.\d{2}\.\d{2}\.\d{5,8}|\d{6})(?:v\d+)?"
);
/// DOI prefixes used by bioRxiv/medRxiv. 2026 preprints carry `10.64898/`
/// (seen in real files) while the same id was `10.1101/` before; a URL or file
/// name does not say which, so every prefix is offered and downstream lookup
/// decides.
const BIORXIV_PREFIXES: [&str; 2] = ["10.1101", "10.64898"];

fn push_biorxiv(c: &mut Vec<Cand>, id: &str, source: IdSource, pos: usize) {
    for prefix in BIORXIV_PREFIXES {
        let doi = format!("{prefix}/{id}");
        push(c, Kind::Biorxiv, doi.clone(), source, pos);
        push(c, Kind::Doi, doi, source, pos);
    }
}

re!(BIORXIV_SUFFIX, r"^(\d{4}\.\d{2}\.\d{2}\.\d{5,8}|\d{6})(?:v\d+)?(?:\.[a-z\-]+)*$");
// `ISBN 978-3-031-51170-7`, `eISBN: 978…`, `ISBN-10 0-387-…`, `ISBN 978-3-031-51171-4 (eBook)`.
re!(ISBN_LABELLED, r"(?i)ISBN(?:-1[03])?\s*(?:\([a-z\s]+\))?\s*[:：]?\s*((?:\d[\s\-‐–]?){9}[\dXx](?:[\s\-‐–]?\d){0,3})");
re!(ISBN_BARE, r"(?:^|[^0-9])(97[89](?:[\-\s]?\d){10})(?:[^0-9]|$)");
re!(PMC, r"(?i)(?:^|[^0-9a-z])(PMC\d{4,9})(?:[^0-9]|$)");
re!(
    PMID,
    r"(?i)(?:pubmed\.ncbi\.nlm\.nih\.gov/|ncbi\.nlm\.nih\.gov/pubmed/|europepmc\.org/abstract/med/|\bPMID\s*[:#]?\s*|\bpubmed\s*id\s*[:#]?\s*)(\d{1,9})(?:[^0-9]|$)"
);
re!(NIHMS, r"(?i)(?:^|[^0-9a-z])nihms[-_ ]?(\d{5,8})(?:[^0-9]|$)");
re!(NATURE_URL, r"(?i)nature\.com/articles/([a-z0-9\-]+)");
re!(NATURE_ID, r"^(?:nature\d{4,6}|s4\d{3,4}-\d{3}-\d{4,5}-[0-9a-z])$");
re!(ELIFE_URL, r"(?i)elifesciences\.org/articles/(\d{4,6})");
re!(URL_TAIL, r"(?i)/(?:pdf|epdf|full|abs|abstract|fulltext|pdfdirect|figures|references|suppinfo)$");
re!(FN_ARXIV, r"(?i)^(?:arxiv[-_ ]?)?(\d{4}\.\d{4,5})(?:v\d+)?(?:[ ._(\-]|$)");
re!(FN_BIORXIV, r"(?i)^(\d{4}\.\d{2}\.\d{2}\.\d{5,8})(?:v\d+|\.full)");
re!(FN_COPY_SUFFIX, r" \(\d+\)$");
re!(FN_DOI_UNDERSCORE, r"(?i)^(10\.\d{4,9})_(.+?)(?:\.pdf)?(?: \(\d+\))?$");

// ------------------------------------------------------------------ scanning

fn push(c: &mut Vec<Cand>, kind: Kind, value: String, source: IdSource, pos: usize) {
    c.push(Cand { kind, value, source, pos });
}

fn scan(text: &str, source: IdSource, c: &mut Vec<Cand>) {
    // pdf-inspector renders links as markdown `[label](url)`; split the two
    // halves so a DOI in the label does not swallow `](url)`.
    let text = &text.replace("](", " ");
    // DOIs, with line-break repair.
    for caps in DOI.captures_iter(text) {
        let g = caps.get(1).unwrap();
        let raw = g.as_str();
        let mut variants = Vec::new();
        if let Some(joined) = join_broken(text, g.end(), raw) {
            variants.push(joined);
        }
        variants.push(raw.to_string());
        for v in variants {
            if let Some(doi) = clean_doi(&v, source == IdSource::Url) {
                if let Some(m) = ARXIV_DOI.captures(&doi) {
                    if let Some(id) = clean_arxiv(&m[1]) {
                        push(c, Kind::Arxiv, id, source, g.start());
                    }
                }
                push(c, Kind::Doi, doi, source, g.start());
            }
        }
    }
    // arXiv
    for caps in ARXIV.captures_iter(text) {
        if let Some(id) = clean_arxiv(&caps[1]) {
            push(c, Kind::Arxiv, id, source, caps.get(0).unwrap().start());
        }
    }
    for caps in ISBN_LABELLED.captures_iter(text) {
        let g = caps.get(1).unwrap();
        if let Some(isbn) = isbn13(g.as_str()) {
            push(c, Kind::Isbn, isbn, source, g.start());
        }
    }
    // bioRxiv / medRxiv
    for caps in BIORXIV_URL.captures_iter(text) {
        push_biorxiv(c, &caps[1], source, caps.get(0).unwrap().start());
    }
    for caps in PMC.captures_iter(text) {
        let g = caps.get(1).unwrap();
        push(c, Kind::Pmcid, g.as_str().to_uppercase(), source, g.start());
    }
    for caps in PMID.captures_iter(text) {
        let g = caps.get(1).unwrap();
        push(c, Kind::Pmid, g.as_str().to_string(), source, g.start());
    }
    for caps in NIHMS.captures_iter(text) {
        let g = caps.get(1).unwrap();
        push(c, Kind::Nihms, format!("NIHMS{}", g.as_str()), source, g.start());
    }
    // Publisher URL -> DOI. Deliberately tiny: only patterns whose URL slug is
    // the DOI suffix by the publisher's own convention.
    //   nature.com/articles/<nature05994 | s41586-020-2649-2>  -> 10.1038/<slug>
    //   elifesciences.org/articles/<NNNNN>                      -> 10.7554/elife.<NNNNN>
    for caps in NATURE_URL.captures_iter(text) {
        let slug = caps[1].to_lowercase();
        if NATURE_ID.is_match(&slug) {
            push(c, Kind::Doi, format!("10.1038/{slug}"), source, caps.get(0).unwrap().start());
        }
    }
    for caps in ELIFE_URL.captures_iter(text) {
        push(c, Kind::Doi, format!("10.7554/elife.{}", &caps[1]), source, caps.get(0).unwrap().start());
    }
}

fn scan_file_name(file_name: &str, c: &mut Vec<Cand>) {
    let name = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    scan(name, IdSource::FileName, c);
    if let Some(m) = FN_ARXIV.captures(name) {
        if let Some(id) = clean_arxiv(&m[1]) {
            push(c, Kind::Arxiv, id, IdSource::FileName, 0);
        }
    }
    if let Some(m) = FN_BIORXIV.captures(name) {
        push_biorxiv(c, &m[1], IdSource::FileName, 0);
    }
    // Publishers and libraries name book files by ISBN: `978-3-031-51171-4.pdf`, `… 9781489923042.pdf`.
    for m in ISBN_BARE.captures_iter(name) {
        if let Some(isbn) = isbn13(&m[1]) {
            push(c, Kind::Isbn, isbn, IdSource::FileName, 0);
        }
    }
    // Nature's own file names are the article slug: `s41586-024-07488-9.pdf`, `nature05994.pdf`.
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s).to_lowercase();
    let stem = FN_COPY_SUFFIX.replace(&stem, "");
    if NATURE_ID.is_match(&stem) {
        push(c, Kind::Doi, format!("10.1038/{stem}"), IdSource::FileName, 0);
    }
    // `10.1038_nature05994.pdf`: the `/` of a DOI is not legal in file names.
    if let Some(m) = FN_DOI_UNDERSCORE.captures(name) {
        if let Some(doi) = clean_doi(&format!("{}/{}", &m[1], &m[2]), false) {
            push(c, Kind::Doi, doi, IdSource::FileName, 0);
        }
    }
    // `pmid12345678.pdf` / `PMC1234567.pdf` are covered by `scan`; bare
    // `PMID_` with an underscore is not.
    if let Some(rest) = name.to_lowercase().strip_prefix("pmid_") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            push(c, Kind::Pmid, digits, IdSource::FileName, 0);
        }
    }
}

/// If a DOI candidate ends at a line break and looks cut mid-token, glue the
/// next line's first token on. Reflowed paragraphs and link labels repeated as
/// their URL (`[…annurev-biochem-](…annurev-biochem-) 061516-044741`) leave a
/// space instead of the break; that is joined only after a `-` or `/` cut.
fn join_broken(text: &str, end: usize, raw: &str) -> Option<String> {
    let after = &text[end..];
    let raw = raw.trim_end_matches(')');
    let (rest, spaced) = match after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n')) {
        Some(r) => (r, false),
        None => (after.strip_prefix([' ', '\t'])?, true),
    };
    let next = rest.trim_start_matches([' ', '\t']).split_whitespace().next()?;
    if next.len() > 40 || next.contains(['"', '<', '>']) {
        return None;
    }
    if spaced && (next.contains("://") || next.starts_with("10.") || !next.starts_with(|c: char| c.is_ascii_alphanumeric())) {
        return None;
    }
    let last = raw.chars().last()?;
    let cut = match last {
        '-' | '/' => true,
        '_' => !spaced,
        '.' => !spaced && next.chars().next().is_some_and(|ch| ch.is_ascii_digit()),
        _ => false,
    };
    cut.then(|| format!("{raw}{next}"))
}

/// An ISBN-10 or ISBN-13 (separators ignored) as a checksum-valid ISBN-13.
pub fn isbn13(raw: &str) -> Option<String> {
    let chars: Vec<char> = raw.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect();
    let digit = |c: &char| c.to_digit(10);
    let check13 = |d: &[u32]| (10 - d.iter().enumerate().map(|(i, x)| if i % 2 == 0 { *x } else { 3 * x }).sum::<u32>() % 10) % 10;
    match chars.len() {
        13 => {
            let d: Vec<u32> = chars.iter().map(digit).collect::<Option<_>>()?;
            (d[..3] == [9, 7, 8] || d[..3] == [9, 7, 9]).then_some(())?;
            (check13(&d[..12]) == d[12]).then(|| chars.iter().collect())
        }
        10 => {
            let d: Vec<u32> = chars[..9].iter().map(digit).collect::<Option<_>>()?;
            let last = if chars[9] == 'X' { 10 } else { digit(&chars[9])? };
            let sum: u32 = d.iter().enumerate().map(|(i, x)| (10 - i as u32) * x).sum::<u32>() + last;
            (sum % 11 == 0).then_some(())?;
            let mut d13 = vec![9, 7, 8];
            d13.extend(&d);
            let c = check13(&d13);
            Some(d13.iter().chain(std::iter::once(&c)).map(|x| char::from_digit(*x, 10).unwrap()).collect())
        }
        _ => None,
    }
}

fn norm_hyphens(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\u{ad}')
        .map(|c| match c {
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2212}' => '-',
            c => c,
        })
        .collect()
}

fn clean_doi(raw: &str, url: bool) -> Option<String> {
    let mut s = norm_hyphens(raw);
    if url {
        if let Some(i) = s.find(['?', '#']) {
            s.truncate(i);
        }
        while let Some(m) = URL_TAIL.find(&s) {
            s.truncate(m.start());
        }
    }
    loop {
        let Some(last) = s.chars().last() else { break };
        let strip = match last {
            '.' | ',' | ';' | ':' | '\'' | '"' | '>' => true,
            ')' => s.matches('(').count() < s.matches(')').count(),
            ']' => s.matches('[').count() < s.matches(']').count(),
            '}' => s.matches('{').count() < s.matches('}').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        s.pop();
    }
    let mut doi = s.to_lowercase();
    if let Some(stripped) = doi.strip_suffix(".pdf") {
        doi = stripped.to_string();
    }
    for prefix in BIORXIV_PREFIXES {
        if let Some(rest) = doi.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) {
            // bioRxiv DOIs: drop `v1.full.pdf`-style URL tails.
            if let Some(m) = BIORXIV_SUFFIX.captures(rest) {
                doi = format!("{prefix}/{}", &m[1]);
            }
        }
    }
    let (_, suffix) = doi.split_once('/')?;
    (suffix.len() >= 3).then_some(doi)
}

fn clean_arxiv(raw: &str) -> Option<String> {
    let mut id = raw.trim().to_lowercase();
    if let Some(i) = id.rfind('v') {
        let tail = &id[i + 1..];
        if i > 0 && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            id.truncate(i);
        }
    }
    if !id.contains('/') {
        // New style `YYMM.NNNN[N]`: month must be valid.
        let (yymm, _) = id.split_once('.')?;
        let mm: u32 = yymm.get(2..)?.parse().ok()?;
        if yymm.len() != 4 || !(1..=12).contains(&mm) {
            return None;
        }
    }
    (!id.is_empty()).then_some(id)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = h {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dois(text: &str) -> Vec<String> {
        find_identifiers(text, None, "x.pdf").dois.into_iter().map(|d| d.0).collect()
    }
    fn arx(text: &str) -> Vec<String> {
        find_identifiers(text, None, "x.pdf").arxiv.into_iter().map(|d| d.0).collect()
    }

    #[test]
    fn isbns() {
        let isbn = |t: &str, f: &str| find_identifiers(t, None, f).isbn.into_iter().map(|d| d.0).collect::<Vec<_>>();
        let copyright = "ISBN 978-3-031-51170-7 ISBN 978-3-031-51171-4 (eBook)\nhttps://doi.org/10.1007/978-3-031-51171-4";
        assert_eq!(isbn(copyright, "x.pdf"), ["9783031511707", "9783031511714"]);
        assert_eq!(isbn("eISBN: 978-1-4899-2304-2", "x.pdf"), ["9781489923042"]);
        // ISBN-10 converted; a wrong check digit is not an ISBN
        assert_eq!(isbn("ISBN 0-306-40615-2", "x.pdf"), ["9780306406157"]);
        assert!(isbn("ISBN 978-3-031-51170-8", "x.pdf").is_empty());
        // bare numbers only count in file names
        assert!(isbn("call 9783031511714 now", "x.pdf").is_empty());
        assert_eq!(isbn("", "978-3-031-51171-4.pdf"), ["9783031511714"]);
        assert_eq!(isbn("", "Low-Temperature Microscopy -- Springer US -- 9781489923042.pdf"), ["9781489923042"]);
        assert_eq!(isbn13("978-7-03-012345-?"), None);
    }

    #[test]
    fn doi_forms() {
        assert_eq!(dois("doi:10.1038/NATURE05994."), ["10.1038/nature05994"]);
        assert_eq!(dois("DOI: 10.1016/j.cell.2020.05.001, published"), ["10.1016/j.cell.2020.05.001"]);
        assert_eq!(dois("https://doi.org/10.1126/science.abc1234)."), ["10.1126/science.abc1234"]);
        assert_eq!(dois("see [10.1000/xyz123]"), ["10.1000/xyz123"]);
        assert_eq!(dois("x210.1000/abc"), Vec::<String>::new());
        // Annual Reviews: the label and its URL both end at the cut, the rest follows a space.
        let annurev = "[https://doi.org/10.1146/annurev-biochem-](https://doi.org/10.1146/annurev-biochem-) 061516-044741 Copyright";
        assert_eq!(dois(annurev)[0], "10.1146/annurev-biochem-061516-044741");
        assert_eq!(dois("http://dx.doi.org/10.1103/PhysRevLett.100.012345"), ["10.1103/physrevlett.100.012345"]);
    }

    #[test]
    fn doi_in_markdown_link() {
        assert_eq!(
            dois("[https://doi.org/10.1038/nature05994](https://doi.org/10.1038/nature05994)"),
            ["10.1038/nature05994"]
        );
    }

    #[test]
    fn doi_balanced_parens_kept() {
        assert_eq!(dois("doi:10.1016/S0140-6736(20)30183-5."), ["10.1016/s0140-6736(20)30183-5"]);
        assert_eq!(dois("(doi:10.1000/abc123)"), ["10.1000/abc123"]);
    }

    #[test]
    fn doi_line_broken() {
        let d = dois("https://doi.org/10.1016/j.cell.2020.\n05.001\nReceived: 1 May");
        assert_eq!(d[0], "10.1016/j.cell.2020.05.001");
        let d = dois("doi:10.1007/s00-\n  123-4567-8 text");
        assert_eq!(d[0], "10.1007/s00-123-4567-8");
        // A sentence-final DOI followed by prose must still be found unjoined.
        let d = dois("doi 10.1000/abc123.\nThe next line");
        assert_eq!(d, ["10.1000/abc123"]);
    }

    #[test]
    fn doi_position_order() {
        let d = dois("Title doi:10.1111/own.paper1 ... References [1] 10.2222/ref.paper2");
        assert_eq!(d, ["10.1111/own.paper1", "10.2222/ref.paper2"]);
    }

    #[test]
    fn arxiv_forms() {
        assert_eq!(arx("arXiv:2301.12345v2 [cs.LG] 3 Jan 2023"), ["2301.12345"]);
        assert_eq!(arx("arXiv:hep-th/9901001v3"), ["hep-th/9901001"]);
        assert_eq!(arx("https://arxiv.org/abs/2301.12345v1"), ["2301.12345"]);
        assert_eq!(arx("https://arxiv.org/pdf/1706.03762.pdf"), ["1706.03762"]);
        assert_eq!(arx("arxiv.org/abs/math.GT/0309136"), ["math.gt/0309136"]);
        assert_eq!(arx("arXiv:2313.00001"), Vec::<String>::new()); // month 13
        assert_eq!(arx("10.48550/arXiv.2301.12345"), ["2301.12345"]);
        assert!(arx("no ids here 2301.12345").is_empty());
    }

    #[test]
    fn biorxiv() {
        let i = find_identifiers("", Some("https://www.biorxiv.org/content/10.1101/2026.10.14.759080v1.full.pdf"), "x.pdf");
        assert_eq!(i.biorxiv_doi[0], ("10.1101/2026.10.14.759080".into(), IdSource::Url));
        assert_eq!(i.biorxiv_doi[1].0, "10.64898/2026.10.14.759080");
        assert_eq!(i.dois[0].0, "10.1101/2026.10.14.759080");
        let i = find_identifiers("", None, "2026.10.14.759080v1.full.pdf");
        assert_eq!(i.biorxiv_doi[0], ("10.1101/2026.10.14.759080".into(), IdSource::FileName));
        let i = find_identifiers("", Some("https://www.medrxiv.org/content/early/2020/03/01/2020.02.28.20029009.full.pdf"), "a.pdf");
        assert_eq!(i.biorxiv_doi[0].0, "10.1101/2020.02.28.20029009");
        let i = find_identifiers("doi: https://doi.org/10.1101/2026.10.14.759080 (which was not certified)", None, "a.pdf");
        assert_eq!(i.dois[0].0, "10.1101/2026.10.14.759080");
        let i = find_identifiers("", Some("https://www.biorxiv.org/content/early/2016/03/01/123456.full.pdf"), "a.pdf");
        assert_eq!(i.biorxiv_doi[0].0, "10.1101/123456");
    }

    #[test]
    fn biorxiv_new_prefix_in_text() {
        let i = find_identifiers("bioRxiv preprint doi: [https://doi.org/10.64898/2026.10.14.759080v1.full](https://doi.org/10.64898/2026.10.14.759080); this version", None, "a.pdf");
        assert_eq!(i.dois[0].0, "10.64898/2026.10.14.759080");
    }

    #[test]
    fn pmc_pmid_nihms() {
        let i = find_identifiers("", Some("https://www.ncbi.nlm.nih.gov/pmc/articles/PMC1234567/pdf/nihms-98765.pdf"), "x.pdf");
        assert_eq!(i.pmcid[0].0, "PMC1234567");
        assert_eq!(i.nihms[0].0, "NIHMS98765");
        let i = find_identifiers("PMCID: PMC7654321  PMID: 31234567", None, "a.pdf");
        assert_eq!(i.pmcid[0].0, "PMC7654321");
        assert_eq!(i.pmid[0].0, "31234567");
        let i = find_identifiers("", Some("https://pubmed.ncbi.nlm.nih.gov/12345678/"), "a.pdf");
        assert_eq!(i.pmid[0], ("12345678".into(), IdSource::Url));
        let i = find_identifiers("", None, "nihms1234567.pdf");
        assert_eq!(i.nihms[0], ("NIHMS1234567".into(), IdSource::FileName));
        let i = find_identifiers("", None, "PMC3456789.pdf");
        assert_eq!(i.pmcid[0].0, "PMC3456789");
        let i = find_identifiers("", Some("https://europepmc.org/articles/PMC555555?pdf=render"), "a.pdf");
        assert_eq!(i.pmcid[0].0, "PMC555555");
    }

    #[test]
    fn publisher_urls() {
        let i = find_identifiers("", Some("https://www.nature.com/articles/nature05994"), "a.pdf");
        assert_eq!(i.dois[0], ("10.1038/nature05994".into(), IdSource::Url));
        let i = find_identifiers("", Some("https://www.nature.com/articles/s41586-020-2649-2.pdf"), "a.pdf");
        assert_eq!(i.dois[0].0, "10.1038/s41586-020-2649-2");
        // Unknown slug shape: no guess.
        let i = find_identifiers("", Some("https://www.nature.com/articles/d41586-020-00001-1"), "a.pdf");
        assert!(i.dois.is_empty());
        let i = find_identifiers("", Some("https://elifesciences.org/articles/54321"), "a.pdf");
        assert_eq!(i.dois[0].0, "10.7554/elife.54321");
        let i = find_identifiers("", Some("https://www.science.org/doi/pdf/10.1126/science.abc1234?download=true"), "a.pdf");
        assert_eq!(i.dois[0].0, "10.1126/science.abc1234");
        let i = find_identifiers("", Some("https://onlinelibrary.wiley.com/doi/10.1002/anie.202012345/pdf"), "a.pdf");
        assert_eq!(i.dois[0].0, "10.1002/anie.202012345");
        let i = find_identifiers("", Some("https://pubs.acs.org/doi/10.1021%2Fja01234a567"), "a.pdf");
        assert_eq!(i.dois[0].0, "10.1021/ja01234a567");
    }

    #[test]
    fn file_names() {
        let i = find_identifiers("", None, "2301.12345v2.pdf");
        assert_eq!(i.arxiv[0], ("2301.12345".into(), IdSource::FileName));
        let i = find_identifiers("", None, "arXiv-1706.03762v5.pdf");
        assert_eq!(i.arxiv[0].0, "1706.03762");
        let i = find_identifiers("", None, "/Users/x/Downloads/10.1038_nature05994.pdf");
        assert_eq!(i.dois[0], ("10.1038/nature05994".into(), IdSource::FileName));
        let i = find_identifiers("", None, "Smith et al 2020.pdf");
        assert!(i.is_empty());
        let i = find_identifiers("", None, "s41586-024-07488-9.pdf");
        assert_eq!(i.dois[0], ("10.1038/s41586-024-07488-9".into(), IdSource::FileName));
        let i = find_identifiers("", None, "s41586-024-07488-9 (1).pdf");
        assert_eq!(i.dois[0].0, "10.1038/s41586-024-07488-9");
        // A supplement of it carries more in its name: not the article slug.
        let i = find_identifiers("", None, "41586_2024_7488_MOESM1_ESM.pdf");
        assert!(i.dois.is_empty());
        let i = find_identifiers("", None, "2026.10.14.759080v1.full.pdf");
        assert_eq!(i.biorxiv_doi.len(), 2);
    }

    #[test]
    fn source_ranking() {
        let i = find_identifiers(
            "doi:10.1111/text.one",
            Some("https://doi.org/10.2222/url.one"),
            "10.3333_file.one.pdf",
        );
        let order: Vec<_> = i.dois.iter().map(|d| d.1).collect();
        assert_eq!(order, [IdSource::Url, IdSource::FileName, IdSource::Text]);
        let i = find_identifiers_in("10.1111/text.one", Some("<prism:doi>10.9999/xmp.one</prism:doi>"), None, "a.pdf");
        assert_eq!(i.dois[0], ("10.9999/xmp.one".into(), IdSource::Xmp));
    }

    #[test]
    fn dedup_keeps_best_source() {
        let i = find_identifiers("10.1111/same.doi", Some("doi.org/10.1111/SAME.DOI"), "a.pdf");
        assert_eq!(i.dois, vec![("10.1111/same.doi".to_string(), IdSource::Url)]);
    }
}
