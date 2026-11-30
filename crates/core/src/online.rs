//! The assistant's online literature search (`search_online`): the scholarly sources of
//! `paperca_meta::search_literature`, with the keys from the app's `.env` and each hit marked
//! when the library already has it (same DOI).

use crate::library::Library;
use crate::{Error, Result};
use paperca_llm::SecretFile;
pub use paperca_meta::{LitHit, LitLink, LitQuery};
use paperca_meta::{LitKeys, search_literature};
use serde::Serialize;

/// `.env` ids of the search keys (`PUBMED_API_KEY`, `SEMANTIC_SCHOLAR_API_KEY`, …).
pub const SEARCH_KEY_IDS: [&str; 5] = ["pubmed", "semantic-scholar", "ieee", "elsevier", "openalex"];

/// One hit, and the library's work with the same DOI if there is one.
#[derive(Debug, Clone, Serialize)]
pub struct OnlineHit {
    #[serde(flatten)]
    pub hit: LitHit,
    pub in_library: Option<i64>,
    /// Where a click should go: see [`best_link`].
    pub best: Option<LitLink>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OnlineResult {
    pub hits: Vec<OnlineHit>,
    pub counts: Vec<(&'static str, usize)>,
    pub errors: Vec<(&'static str, String)>,
}

/// The one address to open for a hit: an open-access PDF first, else the DOI's resolver, else
/// the first landing page, else whatever PDF there is (it may need the user's access).
pub fn best_link(hit: &LitHit) -> Option<LitLink> {
    if let Some(l) = hit.links.iter().find(|l| l.kind == "pdf" && l.open) {
        return Some(l.clone());
    }
    if let Some(d) = &hit.doi {
        return Some(LitLink { kind: "page", url: format!("https://doi.org/{d}"), via: "DOI", open: false });
    }
    hit.links.iter().find(|l| l.kind == "page").or_else(|| hit.links.first()).cloned()
}

impl Library {
    fn search_keys(&self) -> LitKeys {
        let file = SecretFile::new(self.data_dir().join(".env"));
        let [pubmed, semantic_scholar, ieee, elsevier, openalex] =
            SEARCH_KEY_IDS.map(|id| file.get(id).ok().flatten().map(|k| k.expose().to_string()));
        LitKeys { pubmed, semantic_scholar, ieee, elsevier, openalex }
    }

    /// Ask one source a fixed question with the saved keys (the settings' 测试 button): the
    /// number of hits, or why it failed.
    pub async fn probe_search_source(&self, id: &str) -> Result<usize> {
        paperca_meta::probe_source(id, &self.search_keys()).await.map_err(|e| Error::Msg(e.to_string()))
    }

    /// Search the literature online (see the module doc).
    pub async fn search_online(&self, q: &LitQuery) -> Result<OnlineResult> {
        let r = search_literature(q, &self.search_keys()).await.map_err(|e| Error::Msg(e.to_string()))?;
        let works = self.store.works();
        let hits = r
            .hits
            .into_iter()
            .map(|hit| {
                let in_library = hit.doi.as_deref().and_then(|d| works.find_by_doi(d).ok().flatten());
                let best = best_link(&hit);
                OnlineHit { hit, in_library, best }
            })
            .collect();
        Ok(OnlineResult { hits, counts: r.counts, errors: r.errors })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(kind: &'static str, url: &str, open: bool) -> LitLink {
        LitLink { kind, url: url.into(), via: "t", open }
    }

    #[test]
    fn best_link_prefers_open_pdf_then_doi_then_page() {
        let mut h = LitHit { doi: Some("10.1/x".into()), links: vec![l("page", "https://p/1", false), l("pdf", "https://p/closed.pdf", false)], ..Default::default() };
        assert_eq!(best_link(&h).unwrap().url, "https://doi.org/10.1/x");
        h.links.push(l("pdf", "https://p/open.pdf", true));
        assert_eq!(best_link(&h).unwrap().url, "https://p/open.pdf");
        h.doi = None;
        h.links.pop();
        assert_eq!(best_link(&h).unwrap().url, "https://p/1");
        h.links.remove(0);
        assert_eq!(best_link(&h).unwrap().url, "https://p/closed.pdf");
        h.links.clear();
        assert!(best_link(&h).is_none());
    }
}
