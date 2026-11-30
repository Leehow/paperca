//! The two paperca tasks built on the chooser, plus the name -> head cascade.
//! Category descriptions say what each kind of document *is*; the model decides.

use std::future::Future;

use serde::{Deserialize, Serialize};

use crate::chooser::{ChoiceRequest, Chooser};
use crate::error::Result;

#[derive(Debug, Clone, Default)]
pub struct ListingInfo {
    pub file_name: String,
    /// Folder path relative to the home directory.
    pub folder_path: String,
    pub size_bytes: u64,
    pub spotlight_title: Option<String>,
    pub spotlight_authors: Option<Vec<String>>,
    pub where_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperLabel {
    Paper,
    NotPaper,
    Unsure,
}

impl PaperLabel {
    pub fn as_str(self) -> &'static str {
        match self {
            PaperLabel::Paper => "paper",
            PaperLabel::NotPaper => "not_paper",
            PaperLabel::Unsure => "unsure",
        }
    }
}

/// Thresholds on p_paper (code constants; to be calibrated with real data).
pub const PAPER_MIN: f32 = 0.6;
pub const NOT_PAPER_MAX: f32 = 0.25;

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub p_paper: f32,
    pub label: PaperLabel,
    pub confidence: f32,
    /// Probabilities over the listing categories (see `LISTING_OPTIONS`).
    pub probabilities: Vec<f32>,
    /// The single most likely category is "supplementary material".
    pub supplementary: bool,
}

pub fn label_from_p(p: f32) -> PaperLabel {
    if p >= PAPER_MIN {
        PaperLabel::Paper
    } else if p <= NOT_PAPER_MAX {
        PaperLabel::NotPaper
    } else {
        PaperLabel::Unsure
    }
}

/// Identifies model + prompts for stored judgments. Bump the `p<N>` part whenever the model, a
/// prompt or an option text changes: stored judgments are redone when it differs.
pub const CHOOSER_VERSION: &str = "qwen3-1.7b-3d0b7905/p3-head600-scan-unsure";

/// Index of the "supplementary material" option in `LISTING_OPTIONS`.
pub const LISTING_SUPPLEMENT: usize = 4;

pub const LISTING_OPTIONS: [&str; 5] = [
    "Scholarly paper (journal article, preprint, conference paper, thesis, dissertation, review article)",
    "Book, manual, rulebook, or game and hobby material (adventure modules, maps, handouts, novels)",
    "Personal or administrative document (invoice, receipt, contract, form, certificate, report to a funder or employer)",
    "Slides, lecture notes, or personal study notes",
    "Supplementary material of a scholarly paper (supporting information, extra figures, tables, methods or data that accompany a paper but are not the paper itself)",
];



fn listing_state(l: &ListingInfo) -> String {
    let mut s = format!(
        "PDF file in a personal folder (the file itself has not been opened).\nFile name: {}\nFolder: {}\nSize: {:.1} MB\n",
        l.file_name,
        l.folder_path,
        l.size_bytes as f64 / 1_048_576.0
    );
    if let Some(t) = &l.spotlight_title {
        s.push_str(&format!("Embedded title: {t}\n"));
    }
    if let Some(a) = &l.spotlight_authors {
        if !a.is_empty() {
            s.push_str(&format!("Embedded authors: {}\n", a.join("; ")));
        }
    }
    if let Some(w) = &l.where_from {
        s.push_str(&format!("Downloaded from: {w}\n"));
    }
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocType {
    JournalArticle,
    Preprint,
    ConferencePaper,
    Thesis,
    BookOrChapter,
    ReportOrSlides,
    /// Supporting information that accompanies a paper but is not the paper.
    SupplementaryMaterial,
    NotScholarly,
}

impl DocType {
    pub const ALL: [DocType; 8] = [
        DocType::JournalArticle,
        DocType::Preprint,
        DocType::ConferencePaper,
        DocType::Thesis,
        DocType::BookOrChapter,
        DocType::ReportOrSlides,
        DocType::SupplementaryMaterial,
        DocType::NotScholarly,
    ];

    /// Wire / database name (`snake_case`).
    pub fn as_str(self) -> &'static str {
        match self {
            DocType::JournalArticle => "journal_article",
            DocType::Preprint => "preprint",
            DocType::ConferencePaper => "conference_paper",
            DocType::Thesis => "thesis",
            DocType::BookOrChapter => "book_or_chapter",
            DocType::ReportOrSlides => "report_or_slides",
            DocType::SupplementaryMaterial => "supplementary_material",
            DocType::NotScholarly => "not_scholarly",
        }
    }
    /// Counts as "a paper" for the library (book/report/slides do not).
    pub fn is_paper(self) -> bool {
        matches!(
            self,
            DocType::JournalArticle | DocType::Preprint | DocType::ConferencePaper | DocType::Thesis
        )
    }
}

const DOC_TYPE_OPTIONS: [&str; 8] = [
    "journal_article: a peer-reviewed article as published in a journal (title, authors, abstract, journal citation line)",
    "preprint: a manuscript posted to a preprint server before or without peer review",
    "conference_paper: a paper from conference or workshop proceedings",
    "thesis: a master's or doctoral thesis or dissertation, usually with a university cover page",
    "book_or_chapter: a book, a book chapter, a handbook or monograph, or a novel",
    "report_or_slides: a technical, progress or funder report, a white paper, a slide deck, lecture notes, or a manual",
    "supplementary_material: supporting information that accompanies a paper but is not the paper itself (extra figures, tables, methods, data, or a peer-review file)",
    "not_scholarly: anything else: invoice, receipt, contract, form, letter, game rulebook or adventure, magazine, ordinary web page",
];

/// Prompt version of [`Chooser::book_kind`]; stored as `{CHOOSER_VERSION}/{BOOK_KIND_VERSION}`.
pub const BOOK_KIND_VERSION: &str = "book-p2";

/// What kind of book (option 0 is the scholarly one).
pub const BOOK_KIND_OPTIONS: [&str; 4] = [
    "A scholarly or academic book: a research monograph, a university or graduate textbook, an edited volume of research chapters, a methods or protocols collection, conference proceedings, a scientific or medical handbook or reference work, or a chapter of one of these",
    "A game or hobby book: a tabletop role-playing rulebook or sourcebook, an adventure module, a game manual or strategy guide",
    "Fiction, or a popular book for general readers",
    "A practical manual, handbook or guide for an office, an institution, software or a device",
];

#[derive(Debug, Clone, Serialize)]
pub struct BookKindAnswer {
    /// Probability of option 0 (scholarly).
    pub p_scholarly: f32,
    pub choice: usize,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocTypeAnswer {
    pub doc_type: DocType,
    pub probabilities: Vec<(DocType, f32)>,
    pub confidence: f32,
    /// Mass on journal_article + preprint + conference_paper + thesis.
    pub p_paper: f32,
    pub label_mass: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy {
    Name,
    Head,
}

#[derive(Debug, Clone, Serialize)]
pub struct CascadeVerdict {
    pub label: PaperLabel,
    pub p_paper: f32,
    pub decided_by: DecidedBy,
    pub confidence: f32,
    /// The doc type when the head step ran.
    pub doc_type: Option<DocType>,
}

#[derive(Debug, Clone)]
pub struct CascadeOptions {
    /// Stop after the name step when label != unsure and confidence >= this.
    pub name_confidence: f32,
    /// Characters of head text shown to the model.
    pub head_chars: usize,
}

impl Default for CascadeOptions {
    fn default() -> Self {
        Self { name_confidence: 0.5, head_chars: 600 }
    }
}

/// Cut to at most `n` chars on a char boundary, collapsing whitespace runs.
pub fn clip_chars(s: &str, n: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(n).collect()
}

impl Chooser {
    /// Is this (not yet downloaded) PDF likely a scholarly paper, judging by its
    /// listing only?
    pub async fn likely_paper_from_listing(&self, l: &ListingInfo) -> Result<Verdict> {
        let q = ChoiceRequest::new(
            "likely_paper_from_listing",
            &listing_state(l),
            "What kind of document is this PDF most likely to be?",
            &LISTING_OPTIONS,
        );
        let a = self.choice_req(&q).await?;
        let p = a.probabilities[0];
        let label = label_from_p(p);
        let supplementary = a.choice == LISTING_SUPPLEMENT;
        Ok(Verdict { p_paper: p, label, confidence: a.confidence, probabilities: a.probabilities, supplementary })
    }

    /// The first-page classifier: what type of document does this text start?
    pub async fn doc_type_from_head(&self, head_text: &str, file_name: &str) -> Result<DocTypeAnswer> {
        let state = format!(
            "File name: {file_name}\nStart of the first page (may be truncated or contain OCR noise):\n\"\"\"\n{head_text}\n\"\"\""
        );
        let q = ChoiceRequest::new(
            "doc_type_from_head",
            &state,
            "What type of document is this?",
            &DOC_TYPE_OPTIONS,
        );
        let a = self.choice_req(&q).await?;
        let probabilities: Vec<(DocType, f32)> =
            DocType::ALL.iter().cloned().zip(a.probabilities.iter().cloned()).collect();
        let p_paper = probabilities.iter().filter(|(d, _)| d.is_paper()).map(|(_, p)| p).sum();
        Ok(DocTypeAnswer {
            doc_type: DocType::ALL[a.choice],
            probabilities,
            confidence: a.confidence,
            p_paper,
            label_mass: a.label_mass,
        })
    }

    /// For a document already judged a book or chapter: a scholarly book, or another kind?
    /// `front_text` is the start of its front matter (title page, copyright page).
    pub async fn book_kind(&self, front_text: &str, file_name: &str) -> Result<BookKindAnswer> {
        let state = format!(
            "File name: {file_name}\nStart of the book's first pages (may be truncated or contain OCR noise):\n\"\"\"\n{front_text}\n\"\"\""
        );
        let q = ChoiceRequest::new("book_kind", &state, "What kind of book is this?", &BOOK_KIND_OPTIONS);
        let a = self.choice_req(&q).await?;
        Ok(BookKindAnswer { p_scholarly: a.probabilities[0], choice: a.choice, confidence: a.confidence })
    }

    /// Two-step screen: name first; if that is not decisive, judge the head text
    /// (loaded lazily, only when needed).
    pub async fn classify_cascade<F, Fut>(
        &self,
        listing: &ListingInfo,
        head_text_loader: F,
        opts: &CascadeOptions,
    ) -> Result<CascadeVerdict>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Option<String>>,
    {
        let v = self.likely_paper_from_listing(listing).await?;
        let by_name = CascadeVerdict {
            label: v.label,
            p_paper: v.p_paper,
            decided_by: DecidedBy::Name,
            confidence: v.confidence,
            doc_type: None,
        };
        if v.label != PaperLabel::Unsure && v.confidence >= opts.name_confidence {
            return Ok(by_name);
        }
        let head = match head_text_loader().await {
            Some(h) if !clip_chars(&h, opts.head_chars).is_empty() => clip_chars(&h, opts.head_chars),
            _ => return Ok(by_name),
        };
        let d = self.doc_type_from_head(&head, &listing.file_name).await?;
        Ok(CascadeVerdict {
            label: label_from_p(d.p_paper),
            p_paper: d.p_paper,
            decided_by: DecidedBy::Head,
            confidence: d.confidence,
            doc_type: Some(d.doc_type),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_thresholds() {
        assert_eq!(label_from_p(0.9), PaperLabel::Paper);
        assert_eq!(label_from_p(0.1), PaperLabel::NotPaper);
        assert_eq!(label_from_p(0.4), PaperLabel::Unsure);
    }

    #[test]
    fn clip_is_char_safe() {
        let s = "中文 摘要\n\n内容".repeat(50);
        let c = clip_chars(&s, 7);
        assert_eq!(c.chars().count(), 7);
    }

    #[test]
    fn listing_state_includes_optional_fields() {
        let l = ListingInfo {
            file_name: "a.pdf".into(),
            spotlight_authors: Some(vec!["X".into(), "Y".into()]),
            ..Default::default()
        };
        let s = listing_state(&l);
        assert!(s.contains("X; Y") && !s.contains("Downloaded from"));
    }
}
