//! Grounding: deterministic checks that what the model "read" is really printed in the text it
//! was given. Surface-form string matching only (`paperca_meta::title_score`: normalise, slide
//! a window over the text, edit distance), year arithmetic and DOI substring search; no
//! judgment about meaning happens here.

use super::answer::Answer;
use paperca_meta::{Author, FieldSource, WorkMeta, title_score};
use serde::Serialize;

/// Minimum `title_score` of the extracted title (or `title_en`) against the text. Below it the
/// extraction is rejected: the model did not copy a title that is on the page.
pub const TITLE_GROUNDED: f64 = 0.9;
/// Minimum `title_score` of the abstract against the text; below it the abstract is dropped
/// (it was paraphrased, translated or summarised, not excerpted).
pub const ABSTRACT_GROUNDED: f64 = 0.9;
/// Minimum `title_score` for short printed strings (each author name, venue, each keyword);
/// below it that value is dropped. Lower than titles because of superscripts and affiliation
/// marks glued to names in the text layer ("Li Ming1,2").
pub const NAME_GROUNDED: f64 = 0.8;
/// Earliest plausible publication year.
pub const YEAR_MIN: i32 = 1900;
/// Base confidence of a field the model copied and the text confirmed.
pub const LLM_CONFIDENCE: f64 = 0.7;
/// Confidence of fields that cannot be checked against the text (language, document type).
pub const LLM_UNCHECKED_CONFIDENCE: f64 = 0.5;

/// The answer after grounding: only values found in the text survive.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Grounded {
    pub title: String,
    pub title_score: f64,
    /// The printed English title of a non-English paper, if grounded.
    pub title_en: Option<String>,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub abstract_text: Option<String>,
    pub abstract_score: f64,
    pub keywords: Vec<String>,
    pub language: Option<String>,
    pub doi: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    /// ISBN-13s printed in the text (checksum-valid).
    pub isbns: Vec<String>,
    pub doc_type: String,
    /// What was dropped and why (diagnostics, stored with the outcome).
    pub dropped: Vec<String>,
}

/// The current calendar year (UTC), from the system clock.
pub fn current_year() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    year_of_days(secs.div_euclid(86_400))
}

/// Gregorian year of a day count since 1970-01-01 (Howard Hinnant's civil-from-days).
fn year_of_days(z: i64) -> i32 {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2)) as i32
}

/// Mostly Latin letters (ASCII and Latin-1/Extended-A/B), so a title search in OpenAlex /
/// Crossref can work. A script check, not a language guess.
pub fn is_latin_script(s: &str) -> bool {
    let (mut alpha, mut latin) = (0usize, 0usize);
    for c in s.chars().filter(|c| c.is_alphabetic()) {
        alpha += 1;
        if c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c) {
            latin += 1;
        }
    }
    alpha >= 3 && latin * 10 >= alpha * 9
}

/// Widest stretch of text (in chars) over which the characters of a CJK name may be spread.
/// Cover pages laid out as tables split 「王思涵」 across cells: "研究生：王 指导教师：李|思 雪 …|涵".
pub const CJK_NAME_SPAN: usize = 40;

fn is_cjk(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c)
}

/// A 2–4 character CJK name whose characters appear in order within `CJK_NAME_SPAN` chars.
pub fn cjk_name_scattered(name: &str, text: &str) -> bool {
    let want: Vec<char> = name.chars().filter(|c| !c.is_whitespace() && *c != '·').collect();
    if !(2..=4).contains(&want.len()) || !want.iter().all(|c| is_cjk(*c)) {
        return false;
    }
    let hay: Vec<char> = text.chars().collect();
    (0..hay.len()).filter(|&i| hay[i] == want[0]).any(|start| {
        let end = (start + CJK_NAME_SPAN).min(hay.len());
        let mut k = 1;
        for &c in &hay[start + 1..end] {
            if k < want.len() && c == want[k] {
                k += 1;
            }
        }
        k == want.len()
    })
}

/// The year printed in Arabic digits or in Chinese numerals (二〇二三 / 二○二三 / 二零二三).
pub fn year_printed(y: i32, text: &str) -> bool {
    if text.contains(&y.to_string()) {
        return true;
    }
    const DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    ['〇', '○', '零', 'O', '0'].iter().any(|zero| {
        let cn: String = y
            .to_string()
            .chars()
            .map(|d| match d.to_digit(10) {
                Some(0) => *zero,
                Some(n) => DIGITS[n as usize],
                None => d,
            })
            .collect();
        no_ws_lower(text).contains(&cn.to_lowercase())
    })
}

fn no_ws_lower(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// Check `a` against `text`. `Err(reason)`: no usable title is printed, reject.
pub fn ground(a: &Answer, text: &str, this_year: i32) -> Result<Grounded, String> {
    let title = a.title.clone().ok_or("the model found no title")?;
    let score = title_score(&title, text);
    let mut g = Grounded { doc_type: a.doc_type.clone(), ..Default::default() };
    let en = a.title_en.as_ref().map(|t| (t.clone(), title_score(t, text)));
    match en {
        Some((t, s)) if s >= TITLE_GROUNDED => g.title_en = Some(t),
        Some((t, s)) => g.dropped.push(format!("title_en {s:.2} not in the text: {t}")),
        None => {}
    }
    if score < TITLE_GROUNDED {
        return Err(format!("title not found in the text (score {score:.2} < {TITLE_GROUNDED}): {title}"));
    }
    g.title = title;
    g.title_score = score;

    for name in &a.authors {
        let s = title_score(name, text);
        if s >= NAME_GROUNDED || cjk_name_scattered(name, text) {
            g.authors.push(name.clone());
        } else {
            g.dropped.push(format!("author {s:.2}: {name}"));
        }
    }
    if let Some(y) = a.year {
        if !(YEAR_MIN..=this_year + 1).contains(&y) {
            g.dropped.push(format!("year {y} implausible"));
        } else if !year_printed(y, text) {
            g.dropped.push(format!("year {y} not printed"));
        } else {
            g.year = Some(y);
        }
    }
    if let Some(v) = &a.venue {
        let s = title_score(v, text);
        if s >= NAME_GROUNDED {
            g.venue = Some(v.clone());
        } else {
            g.dropped.push(format!("venue {s:.2}: {v}"));
        }
    }
    if let Some(ab) = &a.abstract_text {
        let s = title_score(ab, text);
        if s >= ABSTRACT_GROUNDED {
            g.abstract_text = Some(ab.clone());
            g.abstract_score = s;
        } else {
            g.dropped.push(format!("abstract {s:.2}: not a verbatim excerpt"));
        }
    }
    for k in &a.keywords {
        let s = title_score(k, text);
        if s >= NAME_GROUNDED {
            g.keywords.push(k.clone());
        } else {
            g.dropped.push(format!("keyword {s:.2}: {k}"));
        }
    }
    g.language = a
        .language
        .as_deref()
        .map(str::to_lowercase)
        .filter(|l| (2..=8).contains(&l.len()) && l.chars().all(|c| c.is_ascii_alphabetic() || c == '-'));
    for (slot, value, what) in [(&mut g.publisher, &a.publisher, "publisher"), (&mut g.series, &a.series, "series")] {
        if let Some(v) = value {
            let s = title_score(v, text);
            if s >= NAME_GROUNDED {
                *slot = Some(v.clone());
            } else {
                g.dropped.push(format!("{what} {s:.2}: {v}"));
            }
        }
    }
    // An ISBN counts when it is valid and its digits are printed (separators vary).
    let digits: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    for raw in &a.isbn {
        let printed: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
        match paperca_pdf::isbn13(raw) {
            Some(i) if !printed.is_empty() && digits.contains(&printed) => {
                if !g.isbns.contains(&i) {
                    g.isbns.push(i);
                }
            }
            _ => g.dropped.push(format!("isbn not printed or invalid: {raw}")),
        }
    }
    if let Some(d) = &a.doi {
        let doi = paperca_meta::normalize_doi(d);
        if !doi.is_empty() && no_ws_lower(text).contains(&doi) {
            g.doi = Some(doi);
        } else {
            g.dropped.push(format!("doi not printed: {d}"));
        }
    }
    Ok(g)
}

/// A printed name as an `Author`: "Family, Given" and "Given Family" for spaced names; a name
/// without spaces (Chinese, Japanese, Korean) is kept whole as the family name, so it displays
/// exactly as printed.
pub fn author_of(name: &str) -> Author {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let some = |s: &str| {
        let t = s.trim().trim_matches(',').trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    if let Some((family, given)) = name.split_once(',') {
        return Author { family: some(family), given: some(given), orcid: None };
    }
    match name.rsplit_once(' ') {
        Some((given, family)) => Author { family: some(family), given: some(given), orcid: None },
        None => Author { family: some(&name), given: None, orcid: None },
    }
}

/// `works.type` for an answered document type: books in Crossref's vocabulary (which the store
/// uses to tell a whole book, identified by ISBN, from a chapter), the rest as answered.
pub fn work_type_of(doc_type: &str) -> String {
    match doc_type {
        "book" => "book",
        "book_chapter" => "book-chapter",
        t => t,
    }
    .to_string()
}

/// The work record and its provenance (source `llm`) from a grounded answer.
pub fn to_work(g: &Grounded) -> (WorkMeta, Vec<FieldSource>) {
    let meta = WorkMeta {
        title: Some(g.title.clone()),
        authors: g.authors.iter().map(|a| author_of(a)).collect(),
        year: g.year,
        venue: g.venue.clone(),
        doi: g.doi.clone(),
        abstract_text: g.abstract_text.clone(),
        language: g.language.clone(),
        work_type: Some(work_type_of(&g.doc_type)),
        keywords: g.keywords.clone(),
        isbns: g.isbns.clone(),
        publisher: g.publisher.clone(),
        series: g.series.clone(),
        ..Default::default()
    };
    let mut prov = Vec::new();
    let mut add = |field: &str, present: bool, confidence: f64| {
        if present {
            prov.push(FieldSource { field: field.into(), source: "llm".into(), confidence });
        }
    };
    add("title", true, LLM_CONFIDENCE * g.title_score);
    add("authors", !meta.authors.is_empty(), LLM_CONFIDENCE);
    add("year", meta.year.is_some(), LLM_CONFIDENCE);
    add("venue", meta.venue.is_some(), LLM_CONFIDENCE);
    add("doi", meta.doi.is_some(), LLM_CONFIDENCE);
    add("abstract", meta.abstract_text.is_some(), LLM_CONFIDENCE * g.abstract_score);
    add("keywords", !meta.keywords.is_empty(), LLM_CONFIDENCE);
    add("isbns", !meta.isbns.is_empty(), LLM_CONFIDENCE);
    add("publisher", meta.publisher.is_some(), LLM_CONFIDENCE);
    add("series", meta.series.is_some(), LLM_CONFIDENCE);
    add("language", meta.language.is_some(), LLM_UNCHECKED_CONFIDENCE);
    add("type", true, LLM_UNCHECKED_CONFIDENCE);
    (meta, prov)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZH: &str = "生物物理学报 2023 年 第 39 卷\n组织的冷冻电子断层成像样品制备方法探究\n李明1,2  王芳1*\n\
        1 中国科学院生物物理研究所\n摘要：冷冻电子断层成像技术可以在近生理状态下观察组织的三维结构，但样品制备仍是瓶颈。\
        本文比较了高压冷冻与冷冻聚焦离子束减薄两种方法。\n关键词：冷冻电镜；样品制备\n\
        Exploring sample preparation methods for cryo-electron tomography of tissues\nLI Ming, WANG Fang\n\
        DOI: 10.13345/j.cjb.230001";

    fn zh() -> Answer {
        Answer {
            is_scholarly: true,
            doc_type: "journal_article".into(),
            title: Some("组织的冷冻电子断层成像样品制备方法探究".into()),
            title_en: Some("Exploring sample preparation methods for cryo-electron tomography of tissues".into()),
            authors: vec!["李明".into(), "王芳".into()],
            year: Some(2023),
            venue: Some("生物物理学报".into()),
            abstract_text: Some(
                "冷冻电子断层成像技术可以在近生理状态下观察组织的三维结构，但样品制备仍是瓶颈。本文比较了高压冷冻与冷冻聚焦离子束减薄两种方法。".into(),
            ),
            keywords: vec!["冷冻电镜".into(), "样品制备".into()],
            language: Some("zh".into()),
            doi: Some("https://doi.org/10.13345/J.CJB.230001".into()),
            ..Default::default()
        }
    }

    const BOOK: &str = "[page 1]\nFocus on Structural Biology\nVolume 11\nEditor-in-Chief Wolfgang Baumeister\n\n\
        [page 3]\nFriedrich Förster • Wolfgang Baumeister\nEditors\nCryo-Electron Tomography\nStructural Biology in situ\n\n\
        [page 4]\nISBN 978-3-031-51170-7 ISBN 978-3-031-51171-4 (eBook)\nhttps://doi.org/10.1007/978-3-031-51171-4\n\
        © Springer Nature Switzerland AG 2024\nSpringer Nature Switzerland AG, Cham";

    #[test]
    fn book_fields_are_grounded_and_typed() {
        let a = Answer {
            is_scholarly: true,
            doc_type: "book".into(),
            title: Some("Cryo-Electron Tomography: Structural Biology in situ".into()),
            authors: vec!["Friedrich Förster".into(), "Wolfgang Baumeister".into()],
            year: Some(2024),
            publisher: Some("Springer Nature Switzerland AG".into()),
            series: Some("Focus on Structural Biology".into()),
            isbn: vec!["978-3-031-51170-7".into(), "978-3-031-51171-4".into(), "978-0-00-000000-0".into()],
            ..Default::default()
        };
        let g = ground(&a, BOOK, 2026).unwrap();
        assert_eq!(g.isbns, ["9783031511707", "9783031511714"]);
        assert_eq!(g.series.as_deref(), Some("Focus on Structural Biology"));
        assert!(g.publisher.is_some());
        assert!(g.dropped.iter().any(|d| d.contains("978-0-00-000000-0")));
        let (meta, prov) = to_work(&g);
        assert_eq!(meta.work_type.as_deref(), Some("book"));
        assert!(prov.iter().any(|p| p.field == "isbns"));
        assert_eq!(work_type_of("book_chapter"), "book-chapter");
    }

    #[test]
    fn grounded_chinese_answer_keeps_everything() {
        let g = ground(&zh(), ZH, 2026).unwrap();
        assert!(g.title_score >= 0.99);
        assert_eq!(g.authors, ["李明", "王芳"]);
        assert_eq!(g.year, Some(2023));
        assert!(g.abstract_text.is_some() && g.title_en.is_some());
        assert_eq!(g.keywords.len(), 2);
        assert_eq!(g.doi.as_deref(), Some("10.13345/j.cjb.230001"));
        assert!(g.dropped.is_empty(), "{:?}", g.dropped);
        let (m, prov) = to_work(&g);
        assert_eq!(m.authors[0].display_name(), "李明");
        assert!(prov.iter().all(|p| p.source == "llm"));
        assert!(prov.iter().any(|p| p.field == "abstract"));
    }

    #[test]
    fn ungrounded_title_is_rejected() {
        let a = Answer { title: Some("基于深度学习的蛋白质结构预测方法研究进展".into()), ..zh() };
        let e = ground(&a, ZH, 2026).unwrap_err();
        assert!(e.contains("title not found"), "{e}");
        assert!(ground(&Answer { title: None, ..zh() }, ZH, 2026).is_err());
    }

    #[test]
    fn paraphrased_abstract_and_invented_fields_are_dropped() {
        let a = Answer {
            abstract_text: Some("本研究系统评估了多种组织样品的冷冻制备策略，并提出一种改进的减薄流程。".into()),
            authors: vec!["李明".into(), "张伟".into()],
            venue: Some("中国科学：生命科学".into()),
            keywords: vec!["冷冻电镜".into(), "人工智能".into()],
            doi: Some("10.1038/nature05994".into()),
            title_en: Some("Cryo-ET sample preparation in tissues: a review".into()),
            ..zh()
        };
        let g = ground(&a, ZH, 2026).unwrap();
        assert!(g.abstract_text.is_none());
        assert_eq!(g.authors, ["李明"]);
        assert!(g.venue.is_none() && g.doi.is_none() && g.title_en.is_none());
        assert_eq!(g.keywords, ["冷冻电镜"]);
        assert_eq!(g.dropped.len(), 6, "{:?}", g.dropped);
        let (_, prov) = to_work(&g);
        assert!(!prov.iter().any(|p| p.field == "abstract" || p.field == "venue"));
    }

    #[test]
    fn year_must_be_plausible_and_printed() {
        assert_eq!(ground(&Answer { year: Some(1850), ..zh() }, ZH, 2026).unwrap().year, None);
        assert_eq!(ground(&Answer { year: Some(2028), ..zh() }, "2028 组织的冷冻电子断层成像样品制备方法探究", 2026).unwrap().year, None);
        assert_eq!(ground(&Answer { year: Some(2021), ..zh() }, ZH, 2026).unwrap().year, None, "not printed");
        assert_eq!(ground(&Answer { year: Some(2027), ..zh() }, "2027 组织的冷冻电子断层成像样品制备方法探究", 2026).unwrap().year, Some(2027));
    }

    #[test]
    fn latin_script_and_years() {
        assert!(is_latin_script("Attention Is All You Need"));
        assert!(is_latin_script("Über die Elektrodynamik bewegter Körper"));
        assert!(!is_latin_script("组织的冷冻电子断层成像样品制备方法探究"));
        assert!(!is_latin_script("基于 CNN 的蛋白质结构预测"));
        assert!(!is_latin_script("2024"));
        assert_eq!(year_of_days(0), 1970);
        assert_eq!(year_of_days(20_753), 2026); // 2026-10-27
        assert_eq!(year_of_days(20_819), 2027); // 2027-01-01
        assert_eq!(year_of_days(-1), 1969);
        assert!(current_year() >= 2026);
    }

    #[test]
    fn printed_names_become_authors() {
        let a = author_of("Ashish  Vaswani");
        assert_eq!((a.given.as_deref(), a.family.as_deref()), (Some("Ashish"), Some("Vaswani")));
        let b = author_of("Vaswani, Ashish");
        assert_eq!((b.given.as_deref(), b.family.as_deref()), (Some("Ashish"), Some("Vaswani")));
        let c = author_of("李明");
        assert_eq!((c.family.as_deref(), c.given), (Some("李明"), None));
    }

    #[test]
    fn cjk_names_split_across_table_cells_and_chinese_numeral_years() {
        let cover = "|研|究 生：王 指导教师 ： 李|思 雪 二○二三年六月|涵 明 副教授|";
        assert!(cjk_name_scattered("王思涵", cover));
        assert!(cjk_name_scattered("李雪明", cover));
        assert!(!cjk_name_scattered("王明涵", "王 something 涵"), "every character, in order");
        assert!(!cjk_name_scattered("Wang Sihan", cover), "only CJK names");
        let far = format!("王{}思涵", "x".repeat(60));
        assert!(!cjk_name_scattered("王思涵", &far), "not spread over a whole page");
        assert!(year_printed(2023, cover));
        assert!(year_printed(2023, "二〇二三年"));
        assert!(year_printed(2010, "二零一零年"));
        assert!(year_printed(2017, "Bioinformatics, 2017"));
        assert!(!year_printed(2022, cover));
    }
}
