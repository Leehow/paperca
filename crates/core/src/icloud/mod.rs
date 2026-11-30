//! iCloud placeholders: list the PDFs macOS has not downloaded (`SF_DATALESS`), judge from the
//! listing alone which look like papers, download the chosen ones, run the normal pipeline
//! stages on them and COPY the ones that turn out to be papers into the library. The iCloud
//! originals stay where they are and keep syncing.
//!
//! Nothing here opens a placeholder: listing uses the database and Spotlight, and the only
//! thing that reads content is a download the user explicitly started.

mod backend;
mod job;

pub use crate::filing::{NameParts, Recovery, library_name};
pub use backend::{FileState, IcloudBackend, MdlsSpotlight, SpotMeta, Spotlight, SystemBackend};
pub use job::{DownloadOptions, IcloudFailure, IcloudProgress, IcloudSummary};

use crate::classify::{IDENTIFIER_P, name_identifiers};
use crate::judge::{LABEL_NOT_PAPER, LABEL_PAPER, LABEL_UNSURE, ListingInfo, NullJudge, PaperJudge};
use crate::library::Library;
use crate::pipeline::{StoredIds, par_blocking};
use crate::{Result, home_dir};
use futures::StreamExt;
use futures::future::BoxFuture;
use paperca_meta::{MetaConfig, MetaInput, Resolution, Resolver};
use paperca_store::{PlaceholderRow, StoredVerdict};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

/// Looks a record up by identifier. The real one is the metadata `Resolver`; tests plug in a
/// fake so no network is touched.
pub trait MetadataLookup: Send + Sync {
    fn lookup<'a>(&'a self, input: &'a MetaInput) -> BoxFuture<'a, paperca_meta::Result<Resolution>>;
}

impl MetadataLookup for Resolver {
    fn lookup<'a>(&'a self, input: &'a MetaInput) -> BoxFuture<'a, paperca_meta::Result<Resolution>> {
        Box::pin(self.resolve(input))
    }
}

/// Pluggable collaborators, shared by every clone of a [`Library`].
#[derive(Clone)]
pub struct Deps {
    pub(crate) judge: Arc<dyn PaperJudge>,
    pub(crate) backend: Arc<dyn IcloudBackend>,
    pub(crate) spotlight: Arc<dyn Spotlight>,
    /// None: the real resolver, created on first use.
    pub(crate) lookup: Option<Arc<dyn MetadataLookup>>,
}

impl Default for Deps {
    fn default() -> Self {
        Deps {
            judge: Arc::new(NullJudge),
            backend: Arc::new(SystemBackend),
            spotlight: Arc::new(MdlsSpotlight),
            lookup: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudVerdict {
    /// `paper` | `not_paper` | `unsure`
    pub label: String,
    pub p_paper: f64,
    pub confidence: Option<f64>,
    /// `identifier` (an id in the file name or download origin) | `name`
    pub decided_by: Option<String>,
    /// Looks like supplementary material of a paper (then `label` is `not_paper`).
    pub supplementary: bool,
}

/// The record found for a placeholder's identifier before anything was downloaded. It was
/// never checked against the PDF's own text, hence always `verified: false`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudResolved {
    pub title: String,
    pub doi: Option<String>,
    pub year: Option<i32>,
    pub first_author: Option<String>,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudItem {
    pub path: String,
    /// Parent folder, with the home directory shown as `~`.
    pub folder: String,
    pub size: i64,
    pub verdict: Option<IcloudVerdict>,
    /// Pre-download metadata, when the file name or origin carried an identifier that resolved.
    pub resolved: Option<IcloudResolved>,
    /// Papers are pre-checked in the UI.
    pub selected_default: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IcloudListing {
    pub items: Vec<IcloudItem>,
    pub total_bytes: i64,
}

/// `/Users/me/x` as `~/x`.
pub(crate) fn tildify(p: &str) -> String {
    let home = home_dir();
    let home = home.to_string_lossy();
    match p.strip_prefix(home.as_ref()) {
        Some("") => "~".to_string(),
        Some(rest) if rest.starts_with(std::path::MAIN_SEPARATOR) && home != "/" => format!("~{rest}"),
        _ => p.to_string(),
    }
}

fn normalize_label(l: &str) -> &'static str {
    match l {
        LABEL_PAPER => LABEL_PAPER,
        LABEL_NOT_PAPER => LABEL_NOT_PAPER,
        _ => LABEL_UNSURE,
    }
}

fn base_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Library {
    pub fn set_paper_judge(&self, judge: Arc<dyn PaperJudge>) {
        if let Ok(mut d) = self.shared.icloud.lock() {
            d.judge = judge;
        }
    }

    pub fn set_icloud_backend(&self, backend: Arc<dyn IcloudBackend>) {
        if let Ok(mut d) = self.shared.icloud.lock() {
            d.backend = backend;
        }
    }

    pub fn set_spotlight(&self, spotlight: Arc<dyn Spotlight>) {
        if let Ok(mut d) = self.shared.icloud.lock() {
            d.spotlight = spotlight;
        }
    }

    pub fn set_metadata_lookup(&self, lookup: Arc<dyn MetadataLookup>) {
        if let Ok(mut d) = self.shared.icloud.lock() {
            d.lookup = Some(lookup);
        }
    }

    pub(crate) fn icloud_deps(&self) -> Deps {
        self.shared.icloud.lock().map(|d| d.clone()).unwrap_or_default()
    }

    /// Finish or roll back journaled copies a crash left `planned`. Cheap; call at startup.
    pub fn recover_journal(&self) -> Result<Recovery> {
        crate::filing::recover_journal(&self.store)
    }

    /// The listing verdict of one placeholder. An identifier in the file name or download origin
    /// settles it as a paper (the model never gets to overrule that); otherwise the judge decides
    /// from the listing alone. `None`: the judge could not answer.
    fn judge_placeholder(
        judge: &dyn PaperJudge,
        spot: &dyn Spotlight,
        version: &str,
        r: &PlaceholderRow,
    ) -> Option<StoredVerdict> {
        let p = Path::new(&r.path);
        let file_name = base_name(&r.path);
        if name_identifiers(&file_name, r.where_from.as_deref()).is_some() {
            return Some(StoredVerdict {
                label: LABEL_PAPER.into(),
                p_paper: f64::from(IDENTIFIER_P),
                confidence: Some(f64::from(IDENTIFIER_P)),
                decided_by: Some("identifier".into()),
                version: version.into(),
                ..Default::default()
            });
        }
        let meta = spot.metadata(p);
        let v = judge.try_likely_paper_from_listing(&ListingInfo {
            file_name,
            folder_path: p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
            size_bytes: r.size.max(0) as u64,
            spotlight_title: meta.title,
            spotlight_authors: meta.authors,
            where_from: r.where_from.clone(),
        })?;
        Some(StoredVerdict {
            label: normalize_label(&v.label).into(),
            p_paper: f64::from(v.p_paper).clamp(0.0, 1.0),
            confidence: Some(f64::from(v.confidence)),
            decided_by: Some("name".into()),
            supplementary: v.supplementary,
            version: version.into(),
            ..Default::default()
        })
    }

    /// Look up the identifier of each given placeholder (no head text exists yet, so the record
    /// is accepted unverified) and fill the title, year and first author into `cached`.
    async fn prelookup(
        &self,
        pending: Vec<PlaceholderRow>,
        lookup: Option<Arc<dyn MetadataLookup>>,
        cached: &mut std::collections::HashMap<(String, i64), StoredVerdict>,
        persist: bool,
    ) -> Result<()> {
        let lookup: Arc<dyn MetadataLookup> = match lookup {
            Some(l) => l,
            None => {
                let dir = self.meta_cache_dir();
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    tracing::warn!("pre-download lookup skipped: {e}");
                    return Ok(());
                }
                match Resolver::new(MetaConfig::new(&dir)) {
                    Ok(r) => Arc::new(r),
                    Err(e) => {
                        tracing::warn!("pre-download lookup skipped: {e}");
                        return Ok(());
                    }
                }
            }
        };
        let mut stream = futures::stream::iter(pending)
            .map(|r| {
                let lookup = lookup.clone();
                async move {
                    let ids = name_identifiers(&base_name(&r.path), r.where_from.as_deref());
                    let res = match ids {
                        Some(ids) => {
                            let input = StoredIds::from_found(&ids).into_meta_input(String::new(), String::new(), None);
                            Some(lookup.lookup(&input).await)
                        }
                        None => None,
                    };
                    (r, res)
                }
            })
            .buffer_unordered(8);
        while let Some((r, res)) = stream.next().await {
            let key = (r.path.clone(), r.size);
            let Some(v) = cached.get_mut(&key) else { continue };
            match res {
                Some(Ok(Resolution::Resolved(found))) => {
                    v.title = found.meta.title.clone().filter(|t| !t.trim().is_empty());
                    v.doi = found.meta.doi.clone();
                    v.year = found.meta.year;
                    v.first_author = found.meta.authors.first().and_then(|a| a.family.clone());
                    v.lookup_done = true;
                }
                Some(Ok(Resolution::Unresolved { .. })) | None => v.lookup_done = true,
                // Network trouble: try again at the next listing.
                Some(Err(e)) => tracing::warn!("pre-download lookup for {}: {e}", r.path),
            }
            if persist && v.lookup_done {
                self.store.icloud().set_verdict(&r.path, r.size, v)?;
            }
        }
        Ok(())
    }

    /// The iCloud placeholders the scan recorded, each judged without opening it: an identifier
    /// in the name or origin makes it a paper candidate (and its record is looked up before any
    /// download), everything else goes to the judge (name, folder, size, Spotlight title/authors,
    /// download origin). Verdicts are cached per path + size + judge version when the judge
    /// allows it. Never opens a file.
    pub async fn list_icloud(&self) -> Result<IcloudListing> {
        let rows = self.store.icloud().placeholders()?;
        let keys: Vec<(String, i64)> = rows.iter().map(|r| (r.path.clone(), r.size)).collect();
        let mut cached = self.store.icloud().verdicts(&keys)?;
        let deps = self.icloud_deps();
        let version = deps.judge.version().unwrap_or_default();
        let cacheable = deps.judge.cacheable();

        let todo: Vec<PlaceholderRow> = rows
            .iter()
            .filter(|r| cached.get(&(r.path.clone(), r.size)).is_none_or(|v| v.version != version))
            .cloned()
            .collect();
        if !todo.is_empty() {
            let (judge, spot) = (deps.judge.clone(), deps.spotlight.clone());
            let store = self.store.clone();
            let ver = version.clone();
            par_blocking(
                &self.shared,
                todo,
                4,
                move |r: &PlaceholderRow| Self::judge_placeholder(&*judge, &*spot, &ver, r),
                |_, r, v| {
                    let key = (r.path.clone(), r.size);
                    match v {
                        Some(v) => {
                            if cacheable {
                                store.icloud().set_verdict(&r.path, r.size, &v)?;
                            }
                            cached.insert(key, v);
                        }
                        // The judge could not answer: no verdict (and nothing cached).
                        None => {
                            cached.remove(&key);
                        }
                    }
                    Ok(())
                },
            )
            .await?;
        }

        let pending: Vec<PlaceholderRow> = rows
            .iter()
            .filter(|r| {
                cached
                    .get(&(r.path.clone(), r.size))
                    .is_some_and(|v| v.decided_by.as_deref() == Some("identifier") && !v.lookup_done)
            })
            .cloned()
            .collect();
        if !pending.is_empty() {
            self.prelookup(pending, deps.lookup.clone(), &mut cached, cacheable).await?;
        }

        let mut items: Vec<IcloudItem> = rows
            .into_iter()
            .map(|r| {
                let v = cached.get(&(r.path.clone(), r.size));
                let verdict = v.map(|v| IcloudVerdict {
                    label: v.label.clone(),
                    p_paper: v.p_paper,
                    confidence: v.confidence,
                    decided_by: v.decided_by.clone(),
                    supplementary: v.supplementary,
                });
                let resolved = v.and_then(|v| {
                    v.title.clone().map(|title| IcloudResolved {
                        title,
                        doi: v.doi.clone(),
                        year: v.year,
                        first_author: v.first_author.clone(),
                        verified: false,
                    })
                });
                let folder = Path::new(&r.path)
                    .parent()
                    .map(|d| tildify(&d.to_string_lossy()))
                    .unwrap_or_default();
                IcloudItem {
                    selected_default: verdict.as_ref().is_some_and(|v| v.label == LABEL_PAPER),
                    path: r.path,
                    folder,
                    size: r.size,
                    verdict,
                    resolved,
                }
            })
            .collect();
        items.sort_by(|a, b| a.folder.cmp(&b.folder).then_with(|| a.path.cmp(&b.path)));
        let total_bytes = items.iter().map(|i| i.size).sum();
        Ok(IcloudListing { items, total_bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judge::{DocTypeAnswer, Verdict};
    use paperca_meta::{MetaInput, Resolution};
    use paperca_store::{FileRole, FoundFileRow, Store};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Answers from a table keyed by file name; counts calls.
    struct TableJudge {
        by_name: HashMap<String, (f32, &'static str)>,
        calls: AtomicUsize,
        seen: Mutex<Vec<ListingInfo>>,
        cache: bool,
    }

    impl PaperJudge for TableJudge {
        fn likely_paper_from_listing(&self, i: &ListingInfo) -> Verdict {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push(i.clone());
            let (p, l) = self.by_name.get(&i.file_name).copied().unwrap_or((0.5, "unsure"));
            Verdict::new(p, l)
        }
        fn doc_type_from_head(&self, _: &str, _: &str) -> DocTypeAnswer {
            DocTypeAnswer::not_scholarly()
        }
        fn cacheable(&self) -> bool {
            self.cache
        }
    }

    struct FakeSpot;
    impl Spotlight for FakeSpot {
        fn metadata(&self, path: &Path) -> SpotMeta {
            if path.file_name().is_some_and(|n| n == "attn.pdf") {
                SpotMeta { title: Some("Attention".into()), authors: Some(vec!["Vaswani".into()]) }
            } else {
                SpotMeta::default()
            }
        }
    }

    fn placeholder(store: &Store, path: &str, size: i64, where_from: Option<&str>) {
        store
            .files()
            .upsert_found(&FoundFileRow {
                path: path.into(),
                size,
                mtime_ms: 1,
                dev: 1,
                inode: size,
                dataless: true,
                where_from: where_from.map(Into::into),
                role: FileRole::Linked,
            })
            .unwrap();
    }

    fn lib_with(judge: Arc<TableJudge>) -> Library {
        let lib = Library::new(Store::open_in_memory().unwrap(), std::env::temp_dir().join("paperca-icloud-list"));
        lib.set_paper_judge(judge);
        lib.set_spotlight(Arc::new(FakeSpot));
        lib
    }

    fn judge(cache: bool) -> Arc<TableJudge> {
        Arc::new(TableJudge {
            by_name: HashMap::from([
                ("attn.pdf".to_string(), (0.97, "paper")),
                ("receipt.pdf".to_string(), (0.02, "not_paper")),
            ]),
            calls: AtomicUsize::new(0),
            seen: Mutex::new(vec![]),
            cache,
        })
    }

    #[tokio::test]
    async fn listing_judges_with_spotlight_and_caches_verdicts() {
        let j = judge(true);
        let lib = lib_with(j.clone());
        placeholder(lib.store(), "/icloud/Papers/attn.pdf", 2_000, Some("https://example.org/get?id=7"));
        placeholder(lib.store(), "/icloud/Bills/receipt.pdf", 500, None);
        placeholder(lib.store(), "/icloud/Bills/odd.pdf", 700, None);
        // a normal local file is not a placeholder
        lib.store()
            .files()
            .upsert_found(&FoundFileRow {
                path: "/local/x.pdf".into(),
                size: 9,
                mtime_ms: 1,
                dev: 1,
                inode: 99,
                dataless: false,
                where_from: None,
                role: FileRole::Linked,
            })
            .unwrap();

        let l = lib.list_icloud().await.unwrap();
        assert_eq!(l.items.len(), 3);
        assert_eq!(l.total_bytes, 3_200);
        // grouped by folder, then path
        let order: Vec<&str> = l.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(order, ["/icloud/Bills/odd.pdf", "/icloud/Bills/receipt.pdf", "/icloud/Papers/attn.pdf"]);
        let attn = &l.items[2];
        assert!(attn.selected_default);
        assert_eq!(attn.verdict.as_ref().unwrap().label, "paper");
        assert!(!l.items[1].selected_default);
        let odd = &l.items[0];
        assert_eq!(odd.verdict.as_ref().unwrap().label, "unsure");
        assert!(!odd.selected_default);

        {
            let seen = j.seen.lock().unwrap();
            let a = seen.iter().find(|i| i.file_name == "attn.pdf").unwrap();
            assert_eq!(a.folder_path, "/icloud/Papers");
            assert_eq!(a.size_bytes, 2_000);
            assert_eq!(a.spotlight_title.as_deref(), Some("Attention"));
            assert_eq!(a.spotlight_authors.as_ref().unwrap(), &vec!["Vaswani".to_string()]);
            assert_eq!(a.where_from.as_deref(), Some("https://example.org/get?id=7"));
        }

        // second listing: all verdicts come from the cache
        assert_eq!(j.calls.load(Ordering::SeqCst), 3);
        lib.list_icloud().await.unwrap();
        assert_eq!(j.calls.load(Ordering::SeqCst), 3);

        // a changed size is a new key and is judged again
        placeholder(lib.store(), "/icloud/Papers/attn.pdf", 2_500, None);
        lib.list_icloud().await.unwrap();
        assert_eq!(j.calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn uncacheable_judges_are_asked_every_time() {
        let j = judge(false);
        let lib = lib_with(j.clone());
        placeholder(lib.store(), "/icloud/a/attn.pdf", 10, None);
        lib.list_icloud().await.unwrap();
        lib.list_icloud().await.unwrap();
        assert_eq!(j.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn default_judge_says_unsure_for_everything() {
        let lib = Library::new(Store::open_in_memory().unwrap(), std::env::temp_dir().join("paperca-icloud-null"));
        lib.set_spotlight(Arc::new(FakeSpot));
        placeholder(lib.store(), "/icloud/a/x.pdf", 10, None);
        let l = lib.list_icloud().await.unwrap();
        assert_eq!(l.items[0].verdict.as_ref().unwrap().label, "unsure");
        assert!(!l.items[0].selected_default);
    }

    /// Judge with a version and a call counter; answers "not a paper, sure" for everything.
    struct VJudge {
        version: &'static str,
        calls: AtomicUsize,
        conf: f32,
        supplement: bool,
    }

    impl PaperJudge for VJudge {
        fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Verdict { confidence: self.conf, supplementary: self.supplement, ..Verdict::new(0.02, "not_paper") }
        }
        fn doc_type_from_head(&self, _: &str, _: &str) -> DocTypeAnswer {
            DocTypeAnswer::not_scholarly()
        }
        fn version(&self) -> Option<String> {
            Some(self.version.into())
        }
    }

    fn vjudge(version: &'static str) -> Arc<VJudge> {
        Arc::new(VJudge { version, calls: AtomicUsize::new(0), conf: 0.95, supplement: false })
    }

    struct FakeLookup {
        calls: AtomicUsize,
        fail: bool,
    }

    impl MetadataLookup for FakeLookup {
        fn lookup<'a>(&'a self, input: &'a MetaInput) -> BoxFuture<'a, paperca_meta::Result<Resolution>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let ok = !self.fail;
            let head_empty = input.head_text.is_empty();
            let arxiv = input.arxiv_ids.first().cloned();
            Box::pin(async move {
                assert!(head_empty, "nothing has been downloaded: no head text");
                if !ok {
                    return Err(paperca_meta::Error::Io(std::io::Error::other("offline")));
                }
                Ok(match arxiv.as_deref() {
                    Some("2302.04761") => Resolution::Resolved(Box::new(paperca_meta::Resolved {
                        meta: paperca_store::WorkMeta {
                            title: Some("Toolformer".into()),
                            year: Some(2023),
                            doi: Some("10.48550/arxiv.2302.04761".into()),
                            authors: vec![paperca_store::Author {
                                family: Some("Schick".into()),
                                given: Some("T".into()),
                                orcid: None,
                            }],
                            ..Default::default()
                        },
                        provenance: vec![],
                        verified: false,
                        published_version_doi: None,
                        title_score: 0.7,
                    })),
                    _ => Resolution::Unresolved { reason: "no identifier produced a record".into() },
                })
            })
        }
    }

    #[tokio::test]
    async fn identifier_names_are_papers_without_the_model_and_get_their_record_before_download() {
        let j = vjudge("v1");
        let lib = Library::new(Store::open_in_memory().unwrap(), std::env::temp_dir().join("paperca-icloud-ids"));
        lib.set_paper_judge(j.clone());
        lib.set_spotlight(Arc::new(FakeSpot));
        let lookup = Arc::new(FakeLookup { calls: AtomicUsize::new(0), fail: false });
        lib.set_metadata_lookup(lookup.clone());
        placeholder(lib.store(), "/icloud/x/2302.04761.pdf", 100, None);
        placeholder(lib.store(), "/icloud/x/s41586-024-07488-9.pdf", 200, None);
        placeholder(lib.store(), "/icloud/x/dl.pdf", 300, Some("https://www.biorxiv.org/content/10.1101/2021.05.14.444213v2.full.pdf"));
        placeholder(lib.store(), "/icloud/x/receipt.pdf", 400, None);

        let l = lib.list_icloud().await.unwrap();
        let by = |n: &str| l.items.iter().find(|i| i.path.ends_with(n)).unwrap();
        for n in ["2302.04761.pdf", "s41586-024-07488-9.pdf", "dl.pdf"] {
            let v = by(n).verdict.as_ref().unwrap();
            assert_eq!((v.label.as_str(), v.decided_by.as_deref()), ("paper", Some("identifier")), "{n}");
            assert!((v.p_paper - 0.95).abs() < 1e-6);
            assert!(by(n).selected_default);
        }
        // only the receipt reached the model
        assert_eq!(j.calls.load(Ordering::SeqCst), 1);
        let r = by("receipt.pdf").verdict.as_ref().unwrap();
        assert_eq!((r.label.as_str(), r.decided_by.as_deref()), ("not_paper", Some("name")));
        // the arXiv one resolved before download, unverified; the others found no record
        let res = by("2302.04761.pdf").resolved.as_ref().unwrap();
        assert_eq!((res.title.as_str(), res.year, res.first_author.as_deref(), res.verified), ("Toolformer", Some(2023), Some("Schick"), false));
        assert!(by("s41586-024-07488-9.pdf").resolved.is_none());
        assert_eq!(lookup.calls.load(Ordering::SeqCst), 3);

        // cached: neither the judge nor the lookup runs again
        let l2 = lib.list_icloud().await.unwrap();
        assert_eq!(j.calls.load(Ordering::SeqCst), 1);
        assert_eq!(lookup.calls.load(Ordering::SeqCst), 3);
        assert_eq!(l2.items.iter().find(|i| i.path.ends_with("2302.04761.pdf")).unwrap().resolved, Some(res.clone()));
    }

    #[tokio::test]
    async fn failed_lookups_are_retried_and_a_new_judge_version_rejudges() {
        let j = vjudge("v1");
        let lib = Library::new(Store::open_in_memory().unwrap(), std::env::temp_dir().join("paperca-icloud-ver"));
        lib.set_paper_judge(j.clone());
        lib.set_spotlight(Arc::new(FakeSpot));
        lib.set_metadata_lookup(Arc::new(FakeLookup { calls: AtomicUsize::new(0), fail: true }));
        placeholder(lib.store(), "/icloud/x/2302.04761.pdf", 100, None);
        placeholder(lib.store(), "/icloud/x/odd.pdf", 200, None);
        let l = lib.list_icloud().await.unwrap();
        let it = l.items.iter().find(|i| i.path.ends_with("2302.04761.pdf")).unwrap();
        assert_eq!(it.verdict.as_ref().unwrap().label, "paper", "a failed lookup does not lose the verdict");
        assert!(it.resolved.is_none());

        // network is back: the lookup is retried without judging again
        let lookup = Arc::new(FakeLookup { calls: AtomicUsize::new(0), fail: false });
        lib.set_metadata_lookup(lookup.clone());
        let l = lib.list_icloud().await.unwrap();
        assert_eq!(l.items.iter().find(|i| i.path.ends_with("2302.04761.pdf")).unwrap().resolved.as_ref().unwrap().title, "Toolformer");
        assert_eq!(j.calls.load(Ordering::SeqCst), 1);

        // a different model/prompt version judges again
        let j2 = vjudge("v2");
        lib.set_paper_judge(j2.clone());
        lib.list_icloud().await.unwrap();
        assert_eq!(j2.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn name_only_supplement_is_not_a_paper_and_an_unavailable_model_gives_no_verdict() {
        struct Down;
        impl PaperJudge for Down {
            fn likely_paper_from_listing(&self, _: &ListingInfo) -> Verdict {
                Verdict::unsure()
            }
            fn doc_type_from_head(&self, _: &str, _: &str) -> DocTypeAnswer {
                DocTypeAnswer::not_scholarly()
            }
            fn try_likely_paper_from_listing(&self, _: &ListingInfo) -> Option<Verdict> {
                None
            }
            fn version(&self) -> Option<String> {
                Some("v1".into())
            }
        }
        let lib = Library::new(Store::open_in_memory().unwrap(), std::env::temp_dir().join("paperca-icloud-down"));
        lib.set_spotlight(Arc::new(FakeSpot));
        placeholder(lib.store(), "/icloud/x/moesm1.pdf", 100, None);
        lib.set_paper_judge(Arc::new(Down));
        let l = lib.list_icloud().await.unwrap();
        assert!(l.items[0].verdict.is_none(), "no answer is not stored as 'unsure'");
        assert!(lib.store().icloud().verdicts(&[("/icloud/x/moesm1.pdf".into(), 100)]).unwrap().is_empty());

        let j = Arc::new(VJudge { version: "v1", calls: AtomicUsize::new(0), conf: 0.95, supplement: true });
        lib.set_paper_judge(j);
        let l = lib.list_icloud().await.unwrap();
        let v = l.items[0].verdict.as_ref().unwrap();
        assert_eq!((v.label.as_str(), v.supplementary), ("not_paper", true));
        assert!(!l.items[0].selected_default);
    }

    #[test]
    fn tildify_replaces_home_only_at_a_path_boundary() {
        let home = home_dir().to_string_lossy().into_owned();
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(tildify(&format!("{home}{sep}Documents{sep}x")), format!("~{sep}Documents{sep}x"));
        assert_eq!(tildify(&home), "~");
        assert_eq!(tildify(&format!("{home}2{sep}x")), format!("{home}2{sep}x"));
        assert_eq!(tildify("/other/x"), "/other/x");
    }
}
