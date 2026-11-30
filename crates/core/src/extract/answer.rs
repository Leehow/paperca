//! The extraction prompt and the strict reading of the model's reply.
//!
//! The reply must be one JSON object; it is found tolerantly (code fences, a sentence before
//! or after it) but every field is type-checked. The `doc_type` values are the output format of
//! the question, not a keyword list: the model makes the judgment.

use paperca_llm::{ChatRequest, Message};
use serde::Serialize;
use serde_json::Value;

/// Bump when the prompt or the reading of the answer changes: every blob still without a work
/// is then read again.
pub const PROMPT_VERSION: &str = "extract-v4";

/// Document types the model may answer: the classify stage's vocabulary, with books split into
/// a whole book and a chapter (`book_or_chapter` is still read, from older replies).
pub const DOC_TYPES: &[&str] = &[
    "journal_article",
    "preprint",
    "conference_paper",
    "thesis",
    "book",
    "book_chapter",
    "book_or_chapter",
    "report_or_slides",
    "supplementary_material",
    "not_scholarly",
];

const SYSTEM: &str = r#"你是学术文献元数据抽取器。You extract bibliographic metadata from the first pages of one PDF.

规则 / Rules:
- 只依据下面给出的文本，绝不凭记忆或常识补全；文本里没有印出的字段一律填 null（数组填 []）。
  Use only the text given. Never fill anything in from memory. A field that is not printed is null ([] for arrays).
- 标题、作者、期刊、摘要、关键词都按原文逐字照抄，保持原语言，不翻译、不改写、不纠错。
  Copy title, authors, venue, abstract and keywords exactly as printed, in their original language: no translation, no rewording, no corrections.
- 摘要只能是原文中连续的一段摘录；找不到摘要就填 null，不要自己概括。
  The abstract must be one contiguous verbatim excerpt of the text; if there is none, null. Never summarise.
- DOI 只填本文自己的 DOI（印在页眉、页脚或首页），参考文献里的 DOI 不算。
  doi: only this document's own DOI as printed (header, footer, first page), never one from the references.
- 书（文本按页标了 [page N]）：title 是书名页（title page）上的书名，带副标题；丛书名（如 "Focus on Structural Biology"、"Methods in Molecular Biology"）、半书名页、出版社名都不是书名，丛书名填 series。编者（Edited by …）也按顺序填进 authors。year 取版权页的出版年。isbn 填版权页印出的全部 ISBN。
  Books: title is the book title on the title page (with its subtitle) — not the series name, the half-title or the publisher. Put the series in "series". Editors go into "authors". year is the publication year on the copyright page. isbn: every ISBN printed there.
- 书的章节：title 填章节标题，venue 填所在书的书名。
  A book chapter: title is the chapter title, venue is the book's title.

只回复一个 JSON 对象，不要任何其他文字。Reply with exactly one JSON object and nothing else:
{
  "is_scholarly": true or false,   // 是不是学术文献（论文、预印本、会议论文、学位论文、学术书籍或章节、学术报告或幻灯片、论文的补充材料）。发票、合同、说明书、游戏规则书、简历、新闻等为 false
  "doc_type": "journal_article" | "preprint" | "conference_paper" | "thesis" | "book" | "book_chapter" | "report_or_slides" | "supplementary_material" | "not_scholarly",
  "title": string or null,         // 本文标题，按印刷原文
  "title_en": string or null,      // 若文中另外印有英文标题（例如中文论文的英文题名），逐字照抄；否则 null
  "authors": [string],             // 作者姓名，按印刷顺序，不含单位、上标数字、星号
  "year": integer or null,         // 发表 / 出版年份
  "venue": string or null,         // 期刊、会议、学位授予单位；书的章节填书名；整本书填 null
  "publisher": string or null,     // 书的出版社（论文填 null）
  "series": string or null,        // 书所属的丛书名
  "isbn": [string],                // 书的 ISBN
  "abstract": string or null,      // 摘要原文摘录
  "keywords": [string],            // 文中印出的关键词
  "language": string or null,      // 正文语言，ISO 639-1，如 "zh"、"en"
  "doi": string or null
}"#;

/// The request: file name plus the text of the first pages (for a book its front matter, with
/// page marks). No sampling parameters.
pub fn request(file_name: &str, text: &str) -> ChatRequest {
    let user = format!("文件名 / file name: {file_name}\n\n--- 前几页文本 / text of the first pages ---\n{text}\n--- 结束 / end ---");
    ChatRequest::new(vec![Message::System(SYSTEM.to_string()), Message::User(user)])
}

/// The model's answer, type-checked.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Answer {
    pub is_scholarly: bool,
    pub doc_type: String,
    pub title: Option<String>,
    pub title_en: Option<String>,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    pub keywords: Vec<String>,
    pub language: Option<String>,
    pub doi: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub isbn: Vec<String>,
}

impl Answer {
    /// Scholarly, and the kind of document that becomes a work (supplementary material does not).
    pub fn is_work(&self) -> bool {
        self.is_scholarly && self.doc_type != "not_scholarly" && self.doc_type != "supplementary_material"
    }
}

/// The first complete JSON object in `reply` (after any prose or a code fence).
fn first_object(reply: &str) -> Result<Value, String> {
    let mut rest = reply;
    while let Some(i) = rest.find('{') {
        let mut it = serde_json::Deserializer::from_str(&rest[i..]).into_iter::<Value>();
        if let Some(Ok(v @ Value::Object(_))) = it.next() {
            return Ok(v);
        }
        rest = &rest[i + 1..];
    }
    Err("no JSON object in the reply".into())
}

fn opt_str(v: &Value, k: &str) -> Result<Option<String>, String> {
    match &v[k] {
        Value::Null => Ok(None),
        Value::String(s) => {
            let t = s.trim();
            Ok((!t.is_empty()).then(|| t.to_string()))
        }
        other => Err(format!("{k}: expected a string or null, got {other}")),
    }
}

fn str_list(v: &Value, k: &str) -> Result<Vec<String>, String> {
    match &v[k] {
        Value::Null => Ok(Vec::new()),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| match x {
                Value::String(s) if s.trim().is_empty() => None,
                Value::String(s) => Some(Ok(s.trim().to_string())),
                other => Some(Err(format!("{k}: expected strings, got {other}"))),
            })
            .collect(),
        other => Err(format!("{k}: expected an array, got {other}")),
    }
}

fn opt_year(v: &Value) -> Result<Option<i32>, String> {
    match &v["year"] {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_i64()
            .and_then(|y| i32::try_from(y).ok())
            .map(Some)
            .ok_or_else(|| format!("year: not an integer: {n}")),
        Value::String(s) if s.trim().len() == 4 && s.trim().chars().all(|c| c.is_ascii_digit()) => {
            Ok(s.trim().parse().ok())
        }
        Value::String(s) if s.trim().is_empty() => Ok(None),
        other => Err(format!("year: expected an integer or null, got {other}")),
    }
}

/// Read and type-check a reply. `Err` = not usable (the caller asks once more).
pub fn parse(reply: &str) -> Result<Answer, String> {
    let v = first_object(reply)?;
    let is_scholarly = match &v["is_scholarly"] {
        Value::Bool(b) => *b,
        other => return Err(format!("is_scholarly: expected true or false, got {other}")),
    };
    let doc_type = match &v["doc_type"] {
        Value::String(s) if DOC_TYPES.contains(&s.trim()) => s.trim().to_string(),
        other => return Err(format!("doc_type: not one of the allowed values: {other}")),
    };
    Ok(Answer {
        is_scholarly,
        doc_type,
        title: opt_str(&v, "title")?,
        title_en: opt_str(&v, "title_en")?,
        authors: str_list(&v, "authors")?,
        year: opt_year(&v)?,
        venue: opt_str(&v, "venue")?,
        abstract_text: opt_str(&v, "abstract")?,
        keywords: str_list(&v, "keywords")?,
        language: opt_str(&v, "language")?,
        doi: opt_str(&v, "doi")?,
        publisher: opt_str(&v, "publisher")?,
        series: opt_str(&v, "series")?,
        isbn: str_list(&v, "isbn")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"is_scholarly": true, "doc_type": "journal_article",
        "title": " 组织的冷冻电子断层成像样品制备方法探究 ", "title_en": null,
        "authors": ["李明", "王芳", ""], "year": "2023", "venue": "生物物理学报",
        "abstract": null, "keywords": ["冷冻电镜"], "language": "zh", "doi": null}"#;

    #[test]
    fn reads_a_plain_reply() {
        let a = parse(GOOD).unwrap();
        assert!(a.is_scholarly && a.is_work());
        assert_eq!(a.title.as_deref(), Some("组织的冷冻电子断层成像样品制备方法探究"));
        assert_eq!(a.authors, ["李明", "王芳"]);
        assert_eq!(a.year, Some(2023));
        assert_eq!(a.keywords, ["冷冻电镜"]);
    }

    #[test]
    fn tolerates_fences_and_prose_around_the_object() {
        let fenced = format!("Here is the JSON:\n```json\n{GOOD}\n```\nHope this helps {{.");
        assert_eq!(parse(&fenced).unwrap(), parse(GOOD).unwrap());
        // a brace in the prose before the object
        let prose = format!("Note {{x}} first. {GOOD}");
        assert_eq!(parse(&prose).unwrap().doc_type, "journal_article");
    }

    #[test]
    fn rejects_wrong_types() {
        assert!(parse("no json here").is_err());
        assert!(parse(r#"{"is_scholarly": "yes", "doc_type": "thesis"}"#).is_err());
        assert!(parse(r#"{"is_scholarly": true, "doc_type": "novel"}"#).is_err());
        assert!(parse(r#"{"is_scholarly": true, "doc_type": "thesis", "authors": "A, B"}"#).is_err());
        assert!(parse(r#"{"is_scholarly": true, "doc_type": "thesis", "authors": [1]}"#).is_err());
        assert!(parse(r#"{"is_scholarly": true, "doc_type": "thesis", "year": "circa 1990"}"#).is_err());
        assert!(parse(r#"{"is_scholarly": true, "doc_type": "thesis", "title": 5}"#).is_err());
        // missing optional fields are fine
        let a = parse(r#"{"is_scholarly": false, "doc_type": "not_scholarly"}"#).unwrap();
        assert!(!a.is_work() && a.title.is_none() && a.authors.is_empty());
    }

    #[test]
    fn supplementary_material_is_not_a_work() {
        let a = parse(r#"{"is_scholarly": true, "doc_type": "supplementary_material", "title": "S1"}"#).unwrap();
        assert!(!a.is_work());
        let b = parse(r#"{"is_scholarly": false, "doc_type": "journal_article", "title": "T"}"#).unwrap();
        assert!(!b.is_work(), "is_scholarly false wins");
    }

    #[test]
    fn request_carries_no_sampling_parameters() {
        let r = request("a.pdf", "TEXT");
        assert_eq!(r.messages.len(), 2);
        assert!(r.tools.is_empty());
        let body = paperca_llm::build_body("m", &r);
        let s = body.to_string();
        assert!(!s.contains("temperature") && !s.contains("top_p"), "{s}");
    }
}
