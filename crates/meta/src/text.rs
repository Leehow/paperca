//! Small string helpers shared by the parsers.

use paperca_store::Author;

/// Drop `<...>` tags (JATS / HTML in Crossref text), decode the common entities and
/// collapse whitespace. Pure markup stripping, not interpretation.
pub fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    collapse_ws(&decoded)
}

pub fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn non_empty(s: impl Into<String>) -> Option<String> {
    let s: String = s.into();
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// Split a "Given Middle Family" display name at the last space. Only used for sources that
/// give a single display string (arXiv, OpenAlex); Crossref and bioRxiv give structured names.
pub fn split_display_name(name: &str) -> (Option<String>, Option<String>) {
    let name = collapse_ws(name);
    match name.rsplit_once(' ') {
        Some((given, family)) => (non_empty(given), non_empty(family)),
        None => (None, non_empty(name)),
    }
}

pub fn author_from_display(name: &str, orcid: Option<String>) -> Author {
    let (given, family) = split_display_name(name);
    Author {
        family,
        given,
        orcid,
    }
}

/// `https://orcid.org/0000-0002-1825-0097` -> `0000-0002-1825-0097`.
pub fn bare_orcid(s: &str) -> Option<String> {
    non_empty(s.trim().rsplit('/').next().unwrap_or(""))
}

/// Percent-encode everything but unreserved characters and `/` (for DOIs in a URL path).
pub fn encode_path(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Percent-encode everything but unreserved characters (a query parameter value).
pub fn encode_query(s: &str) -> String {
    encode_path(s).replace('/', "%2F")
}

/// An ISBN-10 or ISBN-13 from a record (separators ignored) as an ISBN-13, checksum-valid.
/// Same rule as `paperca_pdf::isbn13`, which reads them out of PDFs (meta does not depend on
/// the PDF crate).
pub fn isbn13(raw: &str) -> Option<String> {
    let chars: Vec<char> = raw.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect();
    let digit = |c: &char| c.to_digit(10);
    let check13 = |d: &[u32]| (10 - d.iter().enumerate().map(|(i, x)| if i % 2 == 0 { *x } else { 3 * x }).sum::<u32>() % 10) % 10;
    match chars.len() {
        13 => {
            let d: Vec<u32> = chars.iter().map(digit).collect::<Option<_>>()?;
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

/// Year from the first 4 digits of an ISO-ish date.
pub fn year_of(date: &str) -> Option<i32> {
    date.get(..4)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_jats() {
        assert_eq!(
            strip_markup("<jats:p>A &amp; <jats:italic>B</jats:italic>\n  c</jats:p>"),
            "A & B c"
        );
    }

    #[test]
    fn names() {
        let a = author_from_display("Ashish  Vaswani", None);
        assert_eq!(a.family.as_deref(), Some("Vaswani"));
        assert_eq!(a.given.as_deref(), Some("Ashish"));
        assert_eq!(
            bare_orcid("https://orcid.org/0000-0002-1825-0097").unwrap(),
            "0000-0002-1825-0097"
        );
        assert_eq!(
            encode_path("10.1002/(SICI)1097<x>"),
            "10.1002/%28SICI%291097%3Cx%3E"
        );
    }
}
