//! Semantic vectors (DESIGN §8.2): pipeline stage `embed` and vector search.
//!
//! Each work gets a vector of its title and abstract (or, without an abstract, its first
//! pages), and each page of its primary PDF one multimodal vector of the page's text together
//! with a picture of the page ([`PAGE_IMAGE_PX`] long side), so figures and scanned pages count
//! too. Vectors come from the Gemini embedding API ([`paperca_embed`]) when a Google key is
//! saved; without one the stage is skipped. What is embedded once is not sent again unless the
//! model or dimensions change (the version stored with each vector).
//!
//! Search keeps every vector of the current version in memory (a few tens of MB for thousands
//! of pages) and ranks works by the best of their work vector and their page vectors.

use crate::library::Library;
use crate::pipeline::{Report, Reporter, RunGuard, RunOptions, Stage, read_pages_any};
use std::sync::atomic::Ordering;
use crate::{Error, Result, now_ms};
use futures::StreamExt;
use paperca_embed::{EmbedInput, Embedder, Image, doc_text, query_text};
use paperca_store::{EmbedTask, LlmCallRecord};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// Long side of the page picture sent with each page's text.
pub const PAGE_IMAGE_PX: u32 = 512;
/// Pages embedded per work (long books: the first ones, where the contents and introduction are).
pub const MAX_PAGES: i64 = 200;
/// Text per input, in chars (the model reads up to 8192 tokens per input, shared with the image).
pub const MAX_TEXT_CHARS: usize = 6000;
/// Batches in flight per work.
pub const CONCURRENCY: usize = 2;
/// Works prepared and sent at the same time (page rendering runs on blocking threads).
pub const WORKS_IN_FLIGHT: usize = 4;
/// `llm_calls.purpose` of embedding requests.
pub const PURPOSE: &str = "embed";

/// The embedder (when a Google key is saved) and the in-memory vectors of its version.
#[derive(Default)]
pub(crate) struct VectorDeps {
    pub(crate) embedder: Option<Arc<Embedder>>,
    pub(crate) index: Option<Arc<VectorIndex>>,
}

/// All vectors of one version, row-major.
pub(crate) struct VectorIndex {
    version: String,
    dim: usize,
    rows: Vec<(i64, Option<i64>)>,
    data: Vec<f32>,
}

/// A work found by vector search: its best similarity and where it was.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorHit {
    pub work_id: i64,
    pub score: f32,
    /// The page whose vector matched best; `None` when the work vector did.
    pub page: Option<i64>,
}

fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// One unit to embed.
struct Unit {
    work_id: i64,
    sha: Option<String>,
    page: Option<i64>,
    input: EmbedInput,
}

impl Library {
    pub fn set_embedder(&self, e: Option<Arc<Embedder>>) {
        if let Ok(mut d) = self.shared.vectors.lock() {
            d.embedder = e;
            d.index = None;
        }
    }

    pub(crate) fn embedder(&self) -> Option<Arc<Embedder>> {
        self.shared.vectors.lock().ok().and_then(|d| d.embedder.clone())
    }

    /// `provider/model/dim` of the vectors in use, if an embedder is set up.
    pub fn embed_version(&self) -> Option<String> {
        self.embedder().map(|e| e.version())
    }

    /// The units of one work still missing (blocking: reads page text and renders pages).
    fn units_of(&self, t: &EmbedTask, parsed: &Path) -> Vec<Unit> {
        let mut out = Vec::new();
        let path = t.primary_sha.as_deref().and_then(|s| self.blob_path(s).ok().flatten());
        // The page text as cached (with or without OCR: the page picture goes along anyway, so
        // a scanned page is seen either way), else the text layer; never an OCR run here.
        let pages: Vec<(u32, String)> = t
            .primary_sha
            .as_deref()
            .and_then(|sha| read_pages_any(parsed, sha))
            .or_else(|| {
                path.as_deref()
                    .and_then(|p| paperca_pdf::extract_pages(Path::new(p)).ok())
                    .map(|v| v.into_iter().map(|pg| (pg.n, pg.text)).collect())
            })
            .unwrap_or_default();
        if !t.has_work_vector {
            let body = match t.abstract_text.as_deref().filter(|a| !a.trim().is_empty()) {
                Some(a) => a.to_string(),
                None => pages.iter().take(2).map(|(_, x)| x.as_str()).collect::<Vec<_>>().join("\n"),
            };
            out.push(Unit {
                work_id: t.work_id,
                sha: None,
                page: None,
                input: EmbedInput { text: Some(doc_text(&t.title, &truncate(&body, MAX_TEXT_CHARS))), image: None },
            });
        }
        let limit = t.page_count.unwrap_or(pages.len() as i64).min(MAX_PAGES);
        for n in 1..=limit {
            if t.pages_done.contains(&n) {
                continue;
            }
            let text = pages.iter().find(|(p, _)| i64::from(*p) == n).map(|(_, x)| x.trim().to_string()).unwrap_or_default();
            let image = path.as_deref().and_then(|p| paperca_pdf::page_png(Path::new(p), n as u32, PAGE_IMAGE_PX).ok()).map(Image::png);
            if text.is_empty() && image.is_none() {
                continue;
            }
            let label = format!("{} (page {n})", t.title);
            out.push(Unit {
                work_id: t.work_id,
                sha: t.primary_sha.clone(),
                page: Some(n),
                input: EmbedInput {
                    text: (!text.is_empty()).then(|| doc_text(&label, &truncate(&text, MAX_TEXT_CHARS))),
                    image,
                },
            });
        }
        out
    }

    fn record_embed(&self, e: &Embedder, tokens: u64, ms: u64, error: Option<String>) {
        let _ = self.store.llm_calls().record(&LlmCallRecord {
            provider: "google".into(),
            model: e.model.clone(),
            role: None,
            purpose: PURPOSE.into(),
            tokens_in: tokens,
            tokens_out: 0,
            reasoning_tokens: 0,
            latency_ms: ms,
            ok: error.is_none(),
            error,
            at: now_ms(),
        });
    }

    /// Only the stage `embed`, on at most `limit` works (a trial run, or catching up).
    pub async fn run_embed(&self, limit: Option<usize>, on_progress: impl Fn(crate::Progress) + Send + Sync + 'static) -> Result<Report> {
        if self.shared.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(Error::Msg("a scan is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = RunGuard(self.shared.clone());
        let rep = Reporter::new(self.shared.clone(), on_progress, || {});
        let mut r = Report::default();
        let opts = RunOptions { embed_limit: limit, ..Default::default() };
        self.stage_embed(&opts, &rep, &mut r).await?;
        rep.progress(Stage::Done, 1, 1, None);
        Ok(r)
    }

    pub(crate) async fn stage_embed(&self, opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        let Some(embedder) = self.embedder() else { return Ok(()) };
        let version = embedder.version();
        let mut tasks = self.store.embeddings().queue(&version, MAX_PAGES)?;
        if let Some(n) = opts.embed_limit {
            tasks.truncate(n);
        }
        if tasks.is_empty() {
            return Ok(());
        }
        let total = tasks.len();
        rep.progress(Stage::Embed, 0, total, None);
        let parsed = Arc::new(self.parsed_dir());
        // Works in flight: each renders its pages on a blocking thread, then sends its batches.
        let mut works = futures::stream::iter(tasks)
            .map(|t| {
                let (lib, p2, e) = (self.clone(), parsed.clone(), embedder.clone());
                async move {
                    if lib.cancelled() {
                        return (t, Vec::new());
                    }
                    let task = t.clone();
                    let units = tokio::task::spawn_blocking(move || lib.units_of(&task, &p2)).await.unwrap_or_default();
                    let mut batches: Vec<Vec<Unit>> = Vec::new();
                    for u in units {
                        match batches.last_mut() {
                            Some(b) if b.len() < paperca_embed::BATCH => b.push(u),
                            _ => batches.push(vec![u]),
                        }
                    }
                    let results: Vec<(Vec<Unit>, paperca_embed::Result<paperca_embed::Embedded>, u64)> = futures::stream::iter(batches)
                        .map(|b| {
                            let e = e.clone();
                            async move {
                                let inputs: Vec<EmbedInput> = b.iter().map(|u| u.input.clone()).collect();
                                let t0 = Instant::now();
                                let res = e.embed(&inputs).await;
                                (b, res, t0.elapsed().as_millis() as u64)
                            }
                        })
                        .buffer_unordered(CONCURRENCY)
                        .collect()
                        .await;
                    (t, results)
                }
            })
            .buffer_unordered(WORKS_IN_FLIGHT);
        let mut done = 0;
        while let Some((t, results)) = works.next().await {
            for (batch, res, ms) in results {
                match res {
                    Ok(out) => {
                        self.record_embed(&embedder, out.tokens, ms, None);
                        for (u, v) in batch.iter().zip(out.vectors) {
                            self.store.embeddings().put(u.work_id, u.sha.as_deref(), u.page, &version, &v, u.input.image.is_some())?;
                            r.embedded += 1;
                        }
                        r.embed_tokens += out.tokens;
                    }
                    Err(e) => {
                        tracing::warn!("embedding work {}: {e}", t.work_id);
                        self.record_embed(&embedder, 0, ms, Some(e.to_string()));
                        r.embed_failed += batch.len();
                    }
                }
            }
            done += 1;
            rep.progress(Stage::Embed, done, total, None);
        }
        if let Ok(mut d) = self.shared.vectors.lock() {
            d.index = None;
        }
        Ok(())
    }

    /// The vectors of the current version, loaded once.
    fn vector_index(&self) -> Result<Option<Arc<VectorIndex>>> {
        let Some(version) = self.embed_version() else { return Ok(None) };
        if let Some(ix) = self.shared.vectors.lock().ok().and_then(|d| d.index.clone())
            && ix.version == version
        {
            return Ok(Some(ix));
        }
        let all = self.store.embeddings().all(&version)?;
        let dim = all.first().map_or(0, |v| v.vec.len());
        let mut ix = VectorIndex { version, dim, rows: Vec::with_capacity(all.len()), data: Vec::with_capacity(all.len() * dim) };
        for v in all.into_iter().filter(|v| v.vec.len() == dim) {
            ix.rows.push((v.work_id, v.page));
            ix.data.extend_from_slice(&v.vec);
        }
        let ix = Arc::new(ix);
        if let Ok(mut d) = self.shared.vectors.lock() {
            d.index = Some(ix.clone());
        }
        Ok(Some(ix))
    }

    /// One input embedded as a query vector (recorded in the ledger).
    async fn query_vector(&self, e: &Embedder, input: EmbedInput) -> Result<Vec<f32>> {
        let t0 = Instant::now();
        match e.embed(&[input]).await {
            Ok(out) => {
                self.record_embed(e, out.tokens, t0.elapsed().as_millis() as u64, None);
                Ok(out.vectors.into_iter().next().unwrap_or_default())
            }
            Err(err) => {
                self.record_embed(e, 0, t0.elapsed().as_millis() as u64, Some(err.to_string()));
                Err(Error::Msg(err.to_string()))
            }
        }
    }

    /// Rank works against `input` embedded as a query. Empty without vectors.
    async fn search_input(&self, input: EmbedInput, k: usize) -> Result<Vec<VectorHit>> {
        let (Some(e), Some(ix)) = (self.embedder(), self.vector_index()?) else { return Ok(Vec::new()) };
        if ix.rows.is_empty() {
            return Ok(Vec::new());
        }
        let q = self.query_vector(&e, input).await?;
        if q.len() != ix.dim {
            return Ok(Vec::new());
        }
        Ok(rank(&ix, &q, k, None))
    }

    /// Works nearest to `query` (a sentence), best first, at most `k`. Empty without vectors.
    pub async fn vector_search(&self, query: &str, k: usize) -> Result<Vec<VectorHit>> {
        self.search_input(EmbedInput { text: Some(query_text(query)), image: None }, k).await
    }

    /// Works with a page that looks like `image` (a figure, a screenshot; PNG or JPEG), best
    /// first, with the page. Page vectors carry the page picture, so this finds figures.
    pub async fn image_search(&self, image: Image, k: usize) -> Result<Vec<VectorHit>> {
        self.search_input(EmbedInput { text: None, image: Some(image) }, k).await
    }

    /// Works most like `work_id` by meaning (its work vector, else the mean of its page
    /// vectors, against all vectors of the others), itself left out. No API call. Empty when it
    /// has no vectors.
    pub fn similar_works(&self, work_id: i64, k: usize) -> Result<Vec<VectorHit>> {
        let Some(ix) = self.vector_index()? else { return Ok(Vec::new()) };
        let (mut q, mut pages) = (vec![0f32; ix.dim], 0usize);
        let mut own: Option<Vec<f32>> = None;
        for (i, (w, page)) in ix.rows.iter().enumerate() {
            if *w != work_id {
                continue;
            }
            let row = &ix.data[i * ix.dim..(i + 1) * ix.dim];
            match page {
                None => own = Some(row.to_vec()),
                Some(_) => {
                    q.iter_mut().zip(row).for_each(|(a, b)| *a += b);
                    pages += 1;
                }
            }
        }
        let q = match own {
            Some(v) => v,
            None if pages > 0 => q,
            None => return Ok(Vec::new()),
        };
        // Against every vector, each work by its best: a work without an abstract still
        // matches through the page that carries it.
        Ok(rank(&ix, &q, k, Some(work_id)).into_iter().map(|h| VectorHit { page: None, ..h }).collect())
    }
}

/// Best similarity per work, best works first (`skip` left out).
fn rank(ix: &VectorIndex, q: &[f32], k: usize, skip: Option<i64>) -> Vec<VectorHit> {
    let mut best: HashMap<i64, VectorHit> = HashMap::new();
    for (i, (work_id, page)) in ix.rows.iter().enumerate() {
        if Some(*work_id) == skip {
            continue;
        }
        let row = &ix.data[i * ix.dim..(i + 1) * ix.dim];
        let s: f32 = row.iter().zip(q).map(|(a, b)| a * b).sum();
        let e = best.entry(*work_id).or_insert(VectorHit { work_id: *work_id, score: f32::MIN, page: None });
        if s > e.score {
            e.score = s;
            e.page = *page;
        }
    }
    let mut v: Vec<VectorHit> = best.into_values().collect();
    v.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.work_id.cmp(&b.work_id)));
    v.truncate(k);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_rank_by_their_best_vector() {
        let ix = VectorIndex {
            version: "v".into(),
            dim: 2,
            rows: vec![(1, None), (1, Some(3)), (2, None)],
            data: vec![0.0, 1.0, 1.0, 0.0, 0.6, 0.8],
        };
        let hits = rank(&ix, &[1.0, 0.0], 5, None);
        assert_eq!(hits[0], VectorHit { work_id: 1, score: 1.0, page: Some(3) });
        assert_eq!(hits[1].work_id, 2);
        assert_eq!(rank(&ix, &[1.0, 0.0], 1, None).len(), 1);
        assert_eq!(rank(&ix, &[1.0, 0.0], 5, Some(1))[0].work_id, 2);

    }

    #[test]
    fn truncate_is_char_safe() {
        assert_eq!(truncate("冷冻电镜", 2), "冷冻");
        assert_eq!(truncate("ab", 5), "ab");
    }
}
