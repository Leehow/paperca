//! Identifier-driven resolution: fetch candidates, verify against the PDF's first pages,
//! merge field by field with provenance.

use crate::arxiv::{self, ArxivRecord};
use crate::biorxiv::{self, BiorxivRecord};
use crate::http::{Http, MetaConfig};
use crate::idconv::{self, IdRecord};
use crate::verify::{TITLE_ACCEPT, title_score, title_similarity};
use crate::{Error, Result, crossref, normalize_doi, openalex};
use paperca_store::{FieldSource, WorkMeta, is_whole_book};
use std::sync::Arc;

/// Candidates below this are never accepted even as unverified.
const WEAK_ACCEPT: f64 = 0.7;
/// Stop after this many distinct DOIs (a PDF's text can cite dozens).
const MAX_DOI_CANDIDATES: usize = 6;
/// Head text shorter than this cannot verify anything (scanned PDF without a text layer).
const MIN_VERIFIABLE_CHARS: usize = 40;
/// ISBNs looked up per PDF (a copyright page prints the print and electronic ones).
const MAX_ISBN_CANDIDATES: usize = 3;

/// Everything the PDF pipeline learned about a file before asking the network.
#[derive(Debug, Clone, Default)]
pub struct MetaInput {
    /// Candidate DOIs, best first.
    pub dois: Vec<String>,
    pub arxiv_ids: Vec<String>,
    pub pmid: Option<String>,
    pub pmcid: Option<String>,
    /// Text of the first two pages.
    pub head_text: String,
    /// ISBN-13s printed in the front matter or the file name (books).
    pub isbns: Vec<String>,
    /// Text of the front matter of a long document (title page, copyright page; the first
    /// dozen pages), empty for short ones. Records are also verified against it: a book's
    /// title is rarely on its first two pages (series page, half-title).
    pub front_text: String,
    pub pdf_info_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub meta: WorkMeta,
    pub provenance: Vec<FieldSource>,
    /// Title of the record was found on the first pages (or matches the PDF Info title).
    pub verified: bool,
    /// DOI of the journal version when the PDF is a preprint (bioRxiv `published`, arXiv `doi`).
    pub published_version_doi: Option<String>,
    /// Best title match score that led to acceptance, 0..=1.
    pub title_score: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    Resolved(Box<Resolved>),
    Unresolved { reason: String },
}

impl Resolution {
    pub fn resolved(&self) -> Option<&Resolved> {
        match self {
            Resolution::Resolved(r) => Some(r),
            Resolution::Unresolved { .. } => None,
        }
    }
}

pub struct Resolver {
    http: Arc<Http>,
}

/// Records fetched for one candidate identifier.
#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) crossref: Option<WorkMeta>,
    pub(crate) openalex: Option<WorkMeta>,
    pub(crate) arxiv: Option<ArxivRecord>,
    pub(crate) biorxiv: Option<BiorxivRecord>,
    pub(crate) idconv: Option<IdRecord>,
}

impl Parts {
    pub(crate) fn is_empty(&self) -> bool {
        self.crossref.is_none() && self.openalex.is_none() && self.arxiv.is_none()
    }

    /// Primary record to verify (the one that describes this PDF's own title).
    fn title(&self) -> Option<&str> {
        self.crossref
            .as_ref()
            .and_then(|m| m.title.as_deref())
            .or_else(|| self.arxiv.as_ref().and_then(|a| a.meta.title.as_deref()))
            .or_else(|| self.openalex.as_ref().and_then(|m| m.title.as_deref()))
    }
}

pub(crate) struct Attempt {
    parts: Parts,
    doi: Option<String>,
    score: f64,
    verified: bool,
}

#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) first_error: Option<Error>,
    notes: Vec<String>,
}

pub(crate) fn soft<T>(st: &mut Stats, what: &str, r: Result<Option<T>>) -> Option<T> {
    match r {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("{what}: {e}");
            st.notes.push(format!("{what}: {e}"));
            st.first_error.get_or_insert(e);
            None
        }
    }
}

fn norm_arxiv(id: &str) -> String {
    let t = id.trim();
    let t = t
        .strip_prefix("arXiv:")
        .or_else(|| t.strip_prefix("arxiv:"))
        .unwrap_or(t);
    arxiv::split_version(t).0
}

fn is_arxiv_doi(doi: &str) -> Option<String> {
    doi.strip_prefix("10.48550/arxiv.").map(str::to_string)
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Resolver {
    pub fn new(cfg: MetaConfig) -> Result<Self> {
        Ok(Self {
            http: Http::new(cfg)?,
        })
    }

    pub fn with_http(http: Arc<Http>) -> Self {
        Self { http }
    }

    pub(crate) fn http(&self) -> &Http {
        &self.http
    }

    pub(crate) async fn fetch_doi(&self, st: &mut Stats, doi: &str) -> Parts {
        let (c, o) = tokio::join!(
            crossref::fetch(&self.http, doi),
            openalex::fetch(&self.http, "doi", doi)
        );
        Parts {
            crossref: soft(st, "crossref", c),
            openalex: soft(st, "openalex", o),
            ..Default::default()
        }
    }

    async fn fetch_arxiv(&self, st: &mut Stats, id: &str) -> Parts {
        let a = soft(st, "arxiv", arxiv::fetch(&self.http, id).await);
        // OpenAlex indexes arXiv preprints under their DataCite DOI.
        let o = soft(
            st,
            "openalex",
            openalex::fetch(&self.http, "doi", &format!("10.48550/arxiv.{id}")).await,
        );
        Parts {
            arxiv: a,
            openalex: o,
            ..Default::default()
        }
    }

    /// Score a candidate against the PDF text; `None` verdict means "cannot verify".
    pub(crate) fn judge(&self, input: &MetaInput, parts: Parts, doi: Option<String>) -> Attempt {
        let head_ok = input.head_text.trim().chars().count() >= MIN_VERIFIABLE_CHARS
            || input.front_text.trim().chars().count() >= MIN_VERIFIABLE_CHARS;
        let title = parts.title().map(str::to_string);
        let mut score = 0.0;
        let mut verified = false;
        if let Some(t) = &title {
            score = title_score(t, &input.head_text);
            if !input.front_text.is_empty() {
                score = score.max(title_score(t, &input.front_text));
            }
            if let Some(info) = input.pdf_info_title.as_deref() {
                let s = title_similarity(t, info);
                if s >= 0.9 && s > score {
                    score = s;
                }
            }
            verified = score >= TITLE_ACCEPT;
        }
        if !head_ok && !verified {
            // Nothing to verify against: keep the candidate but flag it unverified.
            score = score.max(WEAK_ACCEPT);
        }
        Attempt {
            parts,
            doi,
            score,
            verified,
        }
    }

    pub async fn resolve(&self, input: &MetaInput) -> Result<Resolution> {
        let mut st = Stats::default();
        let mut tried: Vec<Attempt> = Vec::new();
        let note = |s: String| tracing::debug!("{s}");

        let mut dois: Vec<String> = Vec::new();
        let mut arxiv_ids: Vec<String> = input
            .arxiv_ids
            .iter()
            .map(|a| norm_arxiv(a))
            .filter(|a| !a.is_empty())
            .collect();
        for d in &input.dois {
            let d = normalize_doi(d);
            if d.is_empty() || dois.contains(&d) {
                continue;
            }
            match is_arxiv_doi(&d) {
                Some(id) => {
                    if !arxiv_ids.contains(&id) {
                        arxiv_ids.push(id)
                    }
                }
                None => dois.push(d),
            }
        }
        dois.truncate(MAX_DOI_CANDIDATES);

        // PMCID / PMID -> DOI when the PDF printed no DOI of its own.
        let mut idrec: Option<IdRecord> = None;
        let pm_id = input.pmcid.clone().or_else(|| input.pmid.clone());
        if dois.is_empty()
            && let Some(id) = &pm_id
        {
            idrec = soft(&mut st, "idconv", idconv::fetch(&self.http, id).await);
            if let Some(d) = idrec.as_ref().and_then(|r| r.doi.clone())
                && !dois.contains(&d)
            {
                dois.push(d);
            }
        }

        let accepted = |a: &Attempt| a.verified;
        let mut chosen: Option<usize> = None;

        for doi in &dois {
            let mut parts = self.fetch_doi(&mut st, doi).await;
            if parts.is_empty() {
                note(format!("{doi}: no record"));
                continue;
            }
            parts.idconv = idrec.clone();
            let a = self.judge(input, parts, Some(doi.clone()));
            note(format!("{doi}: score {:.2}", a.score));
            let ok = accepted(&a);
            tried.push(a);
            if ok {
                chosen = Some(tried.len() - 1);
                break;
            }
        }

        if chosen.is_none() {
            for id in &arxiv_ids {
                let parts = self.fetch_arxiv(&mut st, id).await;
                if parts.is_empty() {
                    continue;
                }
                let a = self.judge(input, parts, None);
                note(format!("arxiv:{id}: score {:.2}", a.score));
                let ok = accepted(&a);
                tried.push(a);
                if ok {
                    chosen = Some(tried.len() - 1);
                    break;
                }
            }
        }

        // Books: the record of a whole book carrying one of the printed ISBNs.
        if chosen.is_none() {
            'isbn: for isbn in input.isbns.iter().take(MAX_ISBN_CANDIDATES) {
                let recs = soft(&mut st, "crossref", crossref::search_isbn(&self.http, isbn).await.map(Some)).unwrap_or_default();
                for rec in recs.into_iter().filter(|r| is_whole_book(r.work_type.as_deref()) && r.isbns.contains(isbn)) {
                    let doi = rec.doi.clone();
                    if doi.as_ref().is_some_and(|d| tried.iter().any(|a| a.doi.as_ref() == Some(d))) {
                        continue;
                    }
                    // The full record through the DOI (OpenAlex adds ids and citations).
                    let mut parts = match &doi {
                        Some(d) => self.fetch_doi(&mut st, d).await,
                        None => Parts::default(),
                    };
                    if parts.crossref.is_none() {
                        parts.crossref = Some(rec);
                    }
                    let a = self.judge(input, parts, doi);
                    note(format!("isbn:{isbn}: score {:.2}", a.score));
                    let ok = accepted(&a);
                    tried.push(a);
                    if ok {
                        chosen = Some(tried.len() - 1);
                        break 'isbn;
                    }
                }
            }
        }

        // Last resorts: identifiers that were not tried yet.
        if chosen.is_none() && tried.is_empty() {
            if idrec.is_none()
                && let Some(id) = &pm_id
            {
                idrec = soft(&mut st, "idconv", idconv::fetch(&self.http, id).await);
                if let Some(d) = idrec.as_ref().and_then(|r| r.doi.clone())
                    && !dois.contains(&d)
                {
                    let mut parts = self.fetch_doi(&mut st, &d).await;
                    if !parts.is_empty() {
                        parts.idconv = idrec.clone();
                        tried.push(self.judge(input, parts, Some(d)));
                    }
                }
            }
            if tried.is_empty()
                && let Some(pmid) = input.pmid.as_deref()
                && let Some(m) = soft(
                    &mut st,
                    "openalex",
                    openalex::fetch(&self.http, "pmid", pmid).await,
                )
            {
                let doi = m.doi.clone();
                let parts = Parts {
                    openalex: Some(m),
                    ..Default::default()
                };
                tried.push(self.judge(input, parts, doi));
            }
            if let Some(i) = tried.iter().position(accepted) {
                chosen = Some(i);
            }
        }

        let idx = chosen.or_else(|| {
            // Best unverified candidate, if it is at least plausible.
            tried
                .iter()
                .enumerate()
                .filter(|(_, a)| a.score >= WEAK_ACCEPT)
                .max_by(|a, b| a.1.score.total_cmp(&b.1.score))
                .map(|(i, _)| i)
        });
        let Some(idx) = idx else {
            if tried.is_empty() && st.first_error.is_some() {
                return Err(st.first_error.take().expect("checked"));
            }
            let reason = if tried.is_empty() {
                "no identifier produced a record".to_string()
            } else {
                let best = tried.iter().map(|a| a.score).fold(0.0, f64::max);
                format!(
                    "{} candidate record(s) found but none matches the first pages (best title score {best:.2})",
                    tried.len()
                )
            };
            return Ok(Resolution::Unresolved { reason });
        };

        let mut chosen = tried.swap_remove(idx);
        self.enrich(&mut st, &mut chosen, &arxiv_ids).await;
        Ok(Resolution::Resolved(Box::new(merge(chosen))))
    }

    /// Add the preprint / published-version links around a chosen record.
    async fn enrich(&self, st: &mut Stats, a: &mut Attempt, arxiv_ids: &[String]) {
        let title = a.parts.title().map(str::to_string);
        let same = |other: Option<&str>| match (title.as_deref(), other) {
            (Some(t), Some(o)) => title_similarity(t, o) >= TITLE_ACCEPT,
            _ => false,
        };
        if a.parts.arxiv.is_none() {
            for id in arxiv_ids.iter().take(2) {
                if let Some(rec) = soft(st, "arxiv", arxiv::fetch(&self.http, id).await)
                    && same(rec.meta.title.as_deref())
                {
                    a.parts.arxiv = Some(rec);
                    break;
                }
            }
        }
        if let Some(doi) = a.doi.clone()
            && doi.starts_with("10.1101/")
        {
            a.parts.biorxiv = soft(st, "biorxiv", biorxiv::fetch(&self.http, &doi).await);
        }
    }
}

const CORE: &[&str] = &["crossref", "biorxiv", "arxiv", "openalex"];
const ABSTRACT: &[&str] = &["arxiv", "biorxiv", "openalex", "crossref"];
const OA_ONLY: &[&str] = &["openalex"];
const PM_IDS: &[&str] = &["openalex", "idconv"];
const ARXIV_ONLY: &[&str] = &["arxiv"];

pub(crate) fn merge(a: Attempt) -> Resolved {
    let Attempt {
        parts,
        doi,
        score,
        verified,
    } = a;
    let published_version_doi = parts
        .biorxiv
        .as_ref()
        .and_then(|b| b.published_doi.clone())
        .or_else(|| parts.arxiv.as_ref().and_then(|x| x.published_doi.clone()));

    let idmeta = parts.idconv.as_ref().map(|r| WorkMeta {
        pmid: r.pmid.clone(),
        pmcid: r.pmcid.clone(),
        ..Default::default()
    });
    let sources: Vec<(&'static str, &WorkMeta)> = [
        ("crossref", parts.crossref.as_ref()),
        ("biorxiv", parts.biorxiv.as_ref().map(|b| &b.meta)),
        ("arxiv", parts.arxiv.as_ref().map(|x| &x.meta)),
        ("openalex", parts.openalex.as_ref()),
        ("idconv", idmeta.as_ref()),
    ]
    .into_iter()
    .filter_map(|(n, m)| m.map(|m| (n, m)))
    .collect();

    let trust = if verified { 1.0 } else { 0.7 };
    let base = |s: &str| match s {
        "crossref" | "arxiv" | "biorxiv" => 0.95,
        "openalex" => 0.85,
        _ => 0.9,
    };
    // idconv ids are stored under the openalex-compatible provenance label of the NCBI source;
    // the provenance CHECK has no 'ncbi', so attribute them to the closest allowed source.
    let label = |s: &'static str| if s == "idconv" { "openalex" } else { s };

    let mut meta = WorkMeta::default();
    let mut prov: Vec<FieldSource> = Vec::new();
    macro_rules! field {
        ($name:literal, $order:expr, $get:expr, $slot:ident) => {
            let get = $get;
            if let Some((src, v)) = $order.iter().find_map(|s| {
                sources
                    .iter()
                    .find(|(n, _)| n == s)
                    .and_then(|(n, m)| get(m).map(|v| (*n, v)))
            }) {
                meta.$slot = v;
                prov.push(FieldSource {
                    field: $name.into(),
                    source: label(src).into(),
                    confidence: base(src) * trust,
                });
            }
        };
    }
    field!(
        "title",
        CORE,
        |m: &WorkMeta| m.title.clone().map(Some),
        title
    );
    field!(
        "authors",
        CORE,
        |m: &WorkMeta| (!m.authors.is_empty()).then(|| m.authors.clone()),
        authors
    );
    field!("year", CORE, |m: &WorkMeta| m.year.map(Some), year);
    field!("date", CORE, |m: &WorkMeta| m.date.clone().map(Some), date);
    field!(
        "venue",
        CORE,
        |m: &WorkMeta| m.venue.clone().map(Some),
        venue
    );
    field!(
        "volume",
        CORE,
        |m: &WorkMeta| m.volume.clone().map(Some),
        volume
    );
    field!(
        "issue",
        CORE,
        |m: &WorkMeta| m.issue.clone().map(Some),
        issue
    );
    field!(
        "pages",
        CORE,
        |m: &WorkMeta| m.pages.clone().map(Some),
        pages
    );
    field!(
        "language",
        CORE,
        |m: &WorkMeta| m.language.clone().map(Some),
        language
    );
    field!(
        "type",
        CORE,
        |m: &WorkMeta| m.work_type.clone().map(Some),
        work_type
    );
    field!("doi", CORE, |m: &WorkMeta| m.doi.clone().map(Some), doi);
    field!("isbns", CORE, |m: &WorkMeta| (!m.isbns.is_empty()).then(|| m.isbns.clone()), isbns);
    field!("publisher", CORE, |m: &WorkMeta| m.publisher.clone().map(Some), publisher);
    field!("series", CORE, |m: &WorkMeta| m.series.clone().map(Some), series);
    field!(
        "abstract",
        ABSTRACT,
        |m: &WorkMeta| m.abstract_text.clone().map(Some),
        abstract_text
    );
    field!(
        "arxiv_id",
        ARXIV_ONLY,
        |m: &WorkMeta| m.arxiv_id.clone().map(Some),
        arxiv_id
    );
    field!(
        "pmid",
        PM_IDS,
        |m: &WorkMeta| m.pmid.clone().map(Some),
        pmid
    );
    field!(
        "pmcid",
        PM_IDS,
        |m: &WorkMeta| m.pmcid.clone().map(Some),
        pmcid
    );
    field!(
        "openalex_id",
        OA_ONLY,
        |m: &WorkMeta| m.openalex_id.clone().map(Some),
        openalex_id
    );
    // A whole book has no venue: Crossref puts the series there (kept as `series`), OpenAlex
    // the ebook platform ("Humana Press eBooks").
    if is_whole_book(meta.work_type.as_deref()) && meta.venue.take().is_some() {
        prov.retain(|p| p.field != "venue");
    }
    field!(
        "oa_url",
        OA_ONLY,
        |m: &WorkMeta| m.oa_url.clone().map(Some),
        oa_url
    );
    field!(
        "cited_by_count",
        OA_ONLY,
        |m: &WorkMeta| m.cited_by_count.map(Some),
        cited_by_count
    );
    field!(
        "referenced_openalex_ids",
        OA_ONLY,
        |m: &WorkMeta| (!m.referenced_openalex_ids.is_empty())
            .then(|| m.referenced_openalex_ids.clone()),
        referenced_openalex_ids
    );

    // arXiv-only PDF: the work's identity is the arXiv preprint. OpenAlex's canonical record
    // for it may carry another host's DOI / download link, so pin both to arXiv itself.
    if parts.crossref.is_none()
        && parts.biorxiv.is_none()
        && let Some(id) = parts.arxiv.as_ref().and_then(|x| x.meta.arxiv_id.clone())
    {
        prov.retain(|p| p.field != "doi" && p.field != "oa_url");
        meta.doi = Some(format!("10.48550/arxiv.{id}"));
        meta.oa_url = Some(format!("https://arxiv.org/abs/{id}"));
        for f in ["doi", "oa_url"] {
            prov.push(FieldSource {
                field: f.into(),
                source: "arxiv".into(),
                confidence: 0.95 * trust,
            });
        }
    }

    // Fall back to the DOI we looked up when no record echoed it back.
    if meta.doi.is_none() {
        meta.doi = doi.map(|d| normalize_doi(&d));
    }
    if meta.oa_url.is_none()
        && let Some(id) = &meta.arxiv_id
    {
        meta.oa_url = Some(format!("https://arxiv.org/abs/{id}"));
        prov.push(FieldSource {
            field: "oa_url".into(),
            source: "arxiv".into(),
            confidence: 0.95 * trust,
        });
    }

    // Fill missing ORCIDs from the other author lists (same length, same family names).
    if !meta.authors.is_empty() {
        for (_, m) in &sources {
            if m.authors.len() != meta.authors.len() {
                continue;
            }
            for (mine, theirs) in meta.authors.iter_mut().zip(&m.authors) {
                if mine.orcid.is_none()
                    && theirs.orcid.is_some()
                    && alnum_key(mine.family.as_deref().unwrap_or(""))
                        == alnum_key(theirs.family.as_deref().unwrap_or(""))
                {
                    mine.orcid = theirs.orcid.clone();
                }
            }
        }
    }

    Resolved {
        meta,
        provenance: prov,
        verified,
        published_version_doi,
        title_score: score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{arxiv as ax, biorxiv as bx, crossref as cr, openalex as oa};

    fn fixtures_parts() -> Parts {
        Parts {
            crossref: Some(
                cr::parse(include_str!("../tests/fixtures/crossref_nature05994.json")).unwrap(),
            ),
            openalex: Some(
                oa::parse(include_str!("../tests/fixtures/openalex_nature05994.json")).unwrap(),
            ),
            ..Default::default()
        }
    }

    fn head() -> MetaInput {
        MetaInput {
            head_text: "Nature 450, 832-837\nThe molecular architecture of cadherins in native epidermal desmosomes\nAshraf Al-Amoudi, Dennis Diez, Matthew Betts, Achilleas Frangakis".into(),
            ..Default::default()
        }
    }

    #[test]
    fn merge_combines_crossref_core_and_openalex_extras() {
        let r = Resolver::with_http(Http::new(MetaConfig::new(std::env::temp_dir())).unwrap());
        let a = r.judge(
            &head(),
            fixtures_parts(),
            Some("10.1038/nature05994".into()),
        );
        assert!(a.verified, "score {}", a.score);
        let res = merge(a);
        let m = &res.meta;
        assert_eq!(m.doi.as_deref(), Some("10.1038/nature05994"));
        assert_eq!(m.cited_by_count, Some(278));
        assert_eq!(m.openalex_id.as_deref(), Some("W1993229863"));
        assert_eq!(m.pmid.as_deref(), Some("18064004"));
        assert_eq!(m.authors[0].orcid.as_deref(), Some("0000-0002-3349-1948"));
        let src = |f: &str| {
            res.provenance
                .iter()
                .find(|p| p.field == f)
                .map(|p| p.source.clone())
        };
        assert_eq!(src("title").as_deref(), Some("crossref"));
        assert_eq!(src("cited_by_count").as_deref(), Some("openalex"));
        assert_eq!(src("referenced_openalex_ids").as_deref(), Some("openalex"));
        assert!(res.provenance.iter().all(|p| p.confidence > 0.8));
    }

    #[test]
    fn cited_reference_doi_is_rejected() {
        let r = Resolver::with_http(Http::new(MetaConfig::new(std::env::temp_dir())).unwrap());
        let other = MetaInput {
            head_text: "Attention Is All You Need\nAshish Vaswani Google Brain Abstract The dominant sequence transduction models".into(),
            ..Default::default()
        };
        let a = r.judge(&other, fixtures_parts(), Some("10.1038/nature05994".into()));
        assert!(!a.verified);
        assert!(a.score < WEAK_ACCEPT);
    }

    #[test]
    fn no_text_layer_is_unverified_but_kept() {
        let r = Resolver::with_http(Http::new(MetaConfig::new(std::env::temp_dir())).unwrap());
        let a = r.judge(&MetaInput::default(), fixtures_parts(), None);
        assert!(!a.verified);
        assert!(a.score >= WEAK_ACCEPT);
        assert!(!merge(a).verified);
    }

    #[test]
    fn arxiv_and_biorxiv_parts() {
        // arXiv-only: doi pinned to the arXiv DataCite DOI.
        let only = Parts {
            arxiv: ax::parse_feed(include_str!("../tests/fixtures/arxiv_1706.03762.xml")).unwrap(),
            ..Default::default()
        };
        let r = merge(Attempt {
            parts: only,
            doi: None,
            score: 1.0,
            verified: true,
        });
        assert_eq!(r.meta.doi.as_deref(), Some("10.48550/arxiv.1706.03762"));
        let parts = Parts {
            arxiv: ax::parse_feed(include_str!("../tests/fixtures/arxiv_1706.03762.xml")).unwrap(),
            biorxiv: bx::parse_details(include_str!("../tests/fixtures/biorxiv_details.json"))
                .unwrap(),
            ..Default::default()
        };
        let res = merge(Attempt {
            parts,
            doi: None,
            score: 1.0,
            verified: true,
        });
        assert_eq!(res.meta.arxiv_id.as_deref(), Some("1706.03762"));
        assert_eq!(
            res.published_version_doi.as_deref(),
            Some("10.1038/s41586-020-2286-9")
        );
        assert_eq!(
            res.meta.oa_url.as_deref(),
            Some("https://arxiv.org/abs/1706.03762")
        );
        // arXiv's abstract wins over nothing; title comes from bioRxiv before arXiv in CORE order.
        assert!(res.meta.abstract_text.is_some());
    }
}
