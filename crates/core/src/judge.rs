//! The "is this a paper?" seam. Semantic decisions are made by the local chooser model (or the
//! user), never by keyword lists, so the core only knows this trait; `crates/chooser` provides
//! the real implementation and the app wires it in with `Library::set_paper_judge`.

use std::collections::BTreeMap;

/// What a not-yet-downloaded file looks like from its listing alone (nothing is read).
#[derive(Debug, Clone, PartialEq)]
pub struct ListingInfo {
    pub file_name: String,
    pub folder_path: String,
    pub size_bytes: u64,
    /// `kMDItemTitle` from Spotlight, when indexed.
    pub spotlight_title: Option<String>,
    /// `kMDItemAuthors` from Spotlight, when indexed.
    pub spotlight_authors: Option<Vec<String>>,
    /// First http(s) download origin (`kMDItemWhereFroms`), when recorded.
    pub where_from: Option<String>,
}

pub const LABEL_PAPER: &str = "paper";
pub const LABEL_NOT_PAPER: &str = "not_paper";
pub const LABEL_UNSURE: &str = "unsure";

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub p_paper: f32,
    /// `paper` | `not_paper` | `unsure`
    pub label: String,
    /// How decisively the judge chose (0..=1).
    pub confidence: f32,
    /// Looks like supplementary material of a paper (then `label` is `not_paper`).
    pub supplementary: bool,
}

impl Verdict {
    pub fn new(p_paper: f32, label: &str) -> Self {
        Verdict {
            p_paper,
            label: label.into(),
            confidence: 0.0,
            supplementary: false,
        }
    }

    pub fn unsure() -> Self {
        Verdict::new(0.5, LABEL_UNSURE)
    }
}

/// Document type the chooser gives to supporting information of a paper.
pub const DOC_SUPPLEMENT: &str = "supplementary_material";

/// Document-type labels the chooser answers with.
pub const SCHOLARLY_LABELS: &[&str] = &["journal_article", "preprint", "conference_paper", "thesis"];

#[derive(Debug, Clone, PartialEq)]
pub struct DocTypeAnswer {
    /// `journal_article` | `preprint` | `conference_paper` | `thesis` | `book_or_chapter`
    /// | `report_or_slides` | `supplementary_material` | `not_scholarly`
    pub label: String,
    pub probabilities: BTreeMap<String, f32>,
    pub confidence: f32,
    /// Probability mass on the scholarly types.
    pub p_paper: f32,
    /// `paper` | `not_paper` | `unsure`, from `p_paper` (the judge owns the thresholds).
    pub paper_label: String,
}

impl DocTypeAnswer {
    pub fn not_scholarly() -> Self {
        DocTypeAnswer {
            label: "not_scholarly".into(),
            probabilities: BTreeMap::new(),
            confidence: 0.0,
            p_paper: 0.0,
            paper_label: LABEL_NOT_PAPER.into(),
        }
    }

    /// A scholarly label answered with at least `min_confidence`.
    pub fn is_confident_paper(&self, min_confidence: f32) -> bool {
        SCHOLARLY_LABELS.contains(&self.label.as_str()) && self.confidence >= min_confidence
    }
}

pub const BOOK_SCHOLARLY: &str = "scholarly";
pub const BOOK_OTHER: &str = "other";

/// "A scholarly book, or another kind of book?" for a document judged a book or chapter.
#[derive(Debug, Clone, PartialEq)]
pub struct BookAnswer {
    pub p_scholarly: f32,
    /// `scholarly` | `other` (the judge owns the threshold).
    pub label: String,
    pub confidence: f32,
}

/// Mirrors `paperca_chooser::{likely_paper_from_listing, doc_type_from_head, book_kind}`.
pub trait PaperJudge: Send + Sync {
    fn likely_paper_from_listing(&self, info: &ListingInfo) -> Verdict;
    fn doc_type_from_head(&self, head_text: &str, file_name: &str) -> DocTypeAnswer;
    /// Like `likely_paper_from_listing`, but `None` when the judge could not answer (model
    /// unavailable): the caller must not store that as a verdict.
    fn try_likely_paper_from_listing(&self, info: &ListingInfo) -> Option<Verdict> {
        Some(self.likely_paper_from_listing(info))
    }
    /// Like `doc_type_from_head`, but `None` when the judge could not answer.
    fn try_doc_type_from_head(&self, head_text: &str, file_name: &str) -> Option<DocTypeAnswer> {
        Some(self.doc_type_from_head(head_text, file_name))
    }
    /// A scholarly book or another kind, from the start of its front matter. `None`: the judge
    /// cannot answer (no model, or a judge without this question).
    fn try_book_kind(&self, _front_text: &str, _file_name: &str) -> Option<BookAnswer> {
        None
    }
    /// Version of the book judgments; `None` when the judge has no book question.
    fn book_version(&self) -> Option<String> {
        None
    }
    /// Model + prompt version of the judgments. Stored with them; a different version means
    /// "judge again". `None`: a placeholder judge whose answers must not be stored.
    fn version(&self) -> Option<String> {
        None
    }
    /// Whether verdicts may be cached per path + size. Placeholder judges say no, so wiring in
    /// the real one later is not shadowed by cached "unsure" answers.
    fn cacheable(&self) -> bool {
        true
    }
}

/// Knows nothing: every listing is "unsure" and nothing is a scholarly document.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullJudge;

impl PaperJudge for NullJudge {
    fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
        Verdict::unsure()
    }
    fn doc_type_from_head(&self, _: &str, _: &str) -> DocTypeAnswer {
        DocTypeAnswer::not_scholarly()
    }
    fn cacheable(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_judge_is_unsure_and_uncached() {
        let j = NullJudge;
        let v = j.likely_paper_from_listing(&ListingInfo {
            file_name: "a.pdf".into(),
            folder_path: "/x".into(),
            size_bytes: 1,
            spotlight_title: None,
            spotlight_authors: None,
            where_from: None,
        });
        assert_eq!(v.label, LABEL_UNSURE);
        assert!(!j.cacheable());
        assert!(!j.doc_type_from_head("x", "a.pdf").is_confident_paper(0.0));
    }

    #[test]
    fn confident_paper_needs_label_and_confidence() {
        let a = |label: &str, c: f32| DocTypeAnswer {
            label: label.into(),
            probabilities: BTreeMap::new(),
            confidence: c,
            p_paper: 0.0,
            paper_label: LABEL_UNSURE.into(),
        };
        assert!(a("preprint", 0.85).is_confident_paper(0.85));
        assert!(!a("preprint", 0.84).is_confident_paper(0.85));
        assert!(!a("report_or_slides", 0.99).is_confident_paper(0.85));
        assert!(!a(DOC_SUPPLEMENT, 0.99).is_confident_paper(0.85));
    }
}
