//! Library file names (DESIGN §6.7): `{year or _no-year}/{FirstAuthorFamily}{year}-{short-title}.pdf`.
//! Pure string work: illegal characters are cleaned, Chinese titles are kept, length is capped
//! in characters (title) and in bytes (the whole name, APFS allows 255 bytes per component).

/// Folder for papers without a usable year.
pub const NO_YEAR_DIR: &str = "_no-year";
/// Title cap, in characters.
pub const MAX_TITLE_CHARS: usize = 60;
const MAX_AUTHOR_CHARS: usize = 30;
/// Stem budget in bytes, leaving room for `-NN`, `.pdf` and the `.part` scratch affix.
const MAX_STEM_BYTES: usize = 200;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NameParts {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub first_author_family: Option<String>,
    /// Original file stem, used when there is no title at all.
    pub fallback_stem: String,
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\u{00a0}' | '\u{3000}')
}

/// Words joined by `-`; separators and path-illegal characters become word breaks; edges trimmed
/// of `.`/`-`/`_` so the result is never hidden or empty-looking.
fn dashed(s: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in s.chars() {
        if is_separator(c) || c == '-' {
            pending_dash = !out.is_empty();
        } else {
            if pending_dash {
                out.push('-');
                pending_dash = false;
            }
            out.push(c);
        }
    }
    out.trim_matches(|c| matches!(c, '.' | '-' | '_')).to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let cut: String = s.chars().take(max).collect();
    cut.trim_end_matches(['.', '-', '_']).to_string()
}

fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end_matches(['.', '-', '_']).to_string()
}

/// A short, filesystem-safe title: `Attention / Is: All?` becomes `Attention-Is-All`.
pub fn short_title(title: &str) -> String {
    truncate_chars(&dashed(title), MAX_TITLE_CHARS)
}

fn author_part(family: &str) -> String {
    let joined: String = dashed(family).replace('-', "");
    truncate_chars(&joined, MAX_AUTHOR_CHARS)
}

fn usable_year(y: Option<i32>) -> Option<i32> {
    y.filter(|y| (1000..=2200).contains(y))
}

/// `(directory, file stem)`; the caller adds `.pdf` and any `-2` collision suffix.
pub fn library_name(p: &NameParts) -> (String, String) {
    let year = usable_year(p.year);
    let dir = year.map_or_else(|| NO_YEAR_DIR.to_string(), |y| y.to_string());
    let author = p.first_author_family.as_deref().map(author_part).filter(|a| !a.is_empty());
    let title = p
        .title
        .as_deref()
        .map(short_title)
        .filter(|t| !t.is_empty())
        .or_else(|| Some(short_title(&p.fallback_stem)).filter(|t| !t.is_empty()));

    let head = match (&author, year) {
        (Some(a), Some(y)) => Some(format!("{a}{y}")),
        (Some(a), None) => Some(a.clone()),
        (None, Some(y)) => Some(y.to_string()),
        (None, None) => None,
    };
    let stem = match (head, title) {
        (Some(h), Some(t)) => {
            // Keep the head whole; shrink the title to fit the byte budget.
            let room = MAX_STEM_BYTES.saturating_sub(h.len() + 1);
            format!("{h}-{}", truncate_bytes(&t, room))
        }
        (Some(h), None) => truncate_bytes(&h, MAX_STEM_BYTES),
        (None, Some(t)) => truncate_bytes(&t, MAX_STEM_BYTES),
        (None, None) => "untitled".to_string(),
    };
    let stem = stem.trim_end_matches('-').to_string();
    (dir, if stem.is_empty() { "untitled".into() } else { stem })
}

/// File name for the n-th candidate: 1 is `stem.pdf`, 2 is `stem-2.pdf`, and so on.
pub fn candidate_file_name(stem: &str, n: u32) -> String {
    if n <= 1 {
        format!("{stem}.pdf")
    } else {
        format!("{stem}-{n}.pdf")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(title: Option<&str>, year: Option<i32>, fam: Option<&str>) -> NameParts {
        NameParts {
            title: title.map(Into::into),
            year,
            first_author_family: fam.map(Into::into),
            fallback_stem: "scan 0042".into(),
        }
    }

    #[test]
    fn classic_template() {
        let (d, s) = library_name(&parts(Some("Attention Is All You Need"), Some(2017), Some("Vaswani")));
        assert_eq!((d.as_str(), s.as_str()), ("2017", "Vaswani2017-Attention-Is-All-You-Need"));
    }

    #[test]
    fn slashes_and_illegal_characters_are_cleaned() {
        let (_, s) = library_name(&parts(Some("A/B: what? \"if\" <x>|y\\z"), Some(2020), Some("O'Brien")));
        assert_eq!(s, "O'Brien2020-A-B-what-if-x-y-z");
        assert!(!s.contains(['/', ':', '\\', '?', '"', '<', '>', '|']));
    }

    #[test]
    fn chinese_titles_are_kept() {
        let (d, s) = library_name(&parts(Some("基于深度学习的 蛋白质结构预测：综述"), Some(2021), Some("张")));
        assert_eq!(d, "2021");
        assert_eq!(s, "张2021-基于深度学习的-蛋白质结构预测：综述", "full-width punctuation is legal and kept");
    }

    #[test]
    fn long_titles_cap_at_sixty_chars_and_stay_within_filename_bytes() {
        let long: String = "word ".repeat(50);
        let (_, s) = library_name(&parts(Some(&long), Some(2019), Some("Smith")));
        let title = s.strip_prefix("Smith2019-").unwrap();
        assert!(title.chars().count() <= MAX_TITLE_CHARS, "{title}");
        assert!(!s.ends_with('-'));

        // 60 CJK chars are 180 bytes; with a long author the stem must still fit.
        let cjk: String = "题".repeat(100);
        let fam: String = "作".repeat(40);
        let (_, s) = library_name(&parts(Some(&cjk), Some(2019), Some(&fam)));
        assert!(s.len() + ".part".len() + 6 <= 255, "{} bytes", s.len());
    }

    #[test]
    fn missing_pieces_fall_back_sensibly() {
        let (d, s) = library_name(&parts(Some("Only Title"), None, None));
        assert_eq!((d.as_str(), s.as_str()), ("_no-year", "Only-Title"));
        let (_, s) = library_name(&parts(Some("T"), None, Some("Lee")));
        assert_eq!(s, "Lee-T");
        let (d, s) = library_name(&parts(Some("T"), Some(1999), None));
        assert_eq!((d.as_str(), s.as_str()), ("1999", "1999-T"));
        let (_, s) = library_name(&parts(None, Some(2001), Some("Lee")));
        assert_eq!(s, "Lee2001-scan-0042");
        let mut p = parts(None, None, None);
        p.fallback_stem = "///".into();
        assert_eq!(library_name(&p).1, "untitled");
        // nonsense years do not create folders
        assert_eq!(library_name(&parts(Some("T"), Some(12), None)).0, NO_YEAR_DIR);
    }

    #[test]
    fn names_never_start_hidden() {
        assert_eq!(short_title("...Hidden"), "Hidden");
        assert_eq!(short_title("  - -x"), "x");
    }

    #[test]
    fn collision_suffix() {
        assert_eq!(candidate_file_name("A", 1), "A.pdf");
        assert_eq!(candidate_file_name("A", 2), "A-2.pdf");
    }
}
