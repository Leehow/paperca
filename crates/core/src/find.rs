//! "Find me that paper" (DESIGN §8.3): a sentence such as 「我想找李雪明那篇二次电子的文章」 is
//! turned into a library search by the `bulk` role model, in two calls:
//!
//! 1. **plan** — the model rewrites the request into keyword queries for the full-text index
//!    (both languages, synonyms, every spelling of a person's name: the library's metadata is
//!    mostly English, Chinese authors appear as "Xueming Li") and an optional year range;
//! 2. the queries run against the index and, when semantic vectors exist (DESIGN §8.2), the
//!    sentence itself is matched against them (in parallel with step 1); the hit lists are fused
//!    by reciprocal rank (k = 60, the vector list counted [`VECTOR_WEIGHT`] times) and the top
//!    [`MAX_CANDIDATES`] become candidates;
//! 3. **pick** — the model reads the candidates' metadata (all authors, abstract head, keywords)
//!    and returns the ones that fit, best first, each with a one-line reason. Only ids from the
//!    candidate list are accepted.
//!
//! Meaning is decided by the model; the code only searches, fuses and checks ids. No sampling
//! parameters are sent; each call is recorded in `llm_calls` (purposes [`PURPOSE_PLAN`],
//! [`PURPOSE_PICK`]).

use crate::library::WorkSummary;
use crate::{Core, Result, msg};
use paperca_index::SearchQuery;
use paperca_llm::{ChatEvent, ChatRequest, Message};
use paperca_store::Role;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::ops::ControlFlow;

pub const PURPOSE_PLAN: &str = "find_plan";
pub const PURPOSE_PICK: &str = "find_pick";
/// Keyword queries taken from the plan.
pub const MAX_QUERIES: usize = 8;
/// Index hits read per query.
pub const HITS_PER_QUERY: usize = 15;
/// Candidates shown to the model in the pick call.
pub const MAX_CANDIDATES: usize = 24;
/// Reciprocal-rank-fusion constant.
const RRF_K: f64 = 60.0;
/// Characters of each candidate's abstract shown to the model.
const ABSTRACT_HEAD: usize = 400;
/// Authors listed per candidate (the person asked about is often last).
const MAX_AUTHORS: usize = 30;
/// Works taken from the vector search.
pub const VECTOR_HITS: usize = 30;
/// How many times the vector list counts in the fusion (the keyword lists are up to 8 queries).
pub const VECTOR_WEIGHT: usize = 3;
/// Title similarity from which two works read as the same paper (another version).
const SAME_TITLE: f64 = 0.9;
/// Largest image accepted for image search.
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Characters of the best-matching page shown to the model.
const PAGE_EXCERPT: usize = 300;

#[derive(Debug, Clone, Serialize)]
pub struct FoundPaper {
    pub work: WorkSummary,
    /// One line in Chinese: why this paper fits the request.
    pub why: String,
    /// The page the semantic search matched best, if it matched a page (open it there).
    pub page: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FindResult {
    /// Best first; empty when nothing in the library fits.
    pub items: Vec<FoundPaper>,
    /// The keyword queries that were run (shown so the user can see what was searched).
    pub queries: Vec<String>,
    /// How many candidates the model read.
    pub candidates: usize,
}

/// What the plan call asks the index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub queries: Vec<String>,
    pub year_from: Option<i32>,
    pub year_to: Option<i32>,
}

const PLAN_SYSTEM: &str = r#"你帮用户在他自己的本地论文库里找论文。用户用一句话描述想找的论文，你把它改写成全文检索用的关键词查询。

论文库的情况：
- 检索覆盖标题、作者、摘要、关键词、期刊和全文；按词匹配，不理解句子。
- 大多数论文的元数据是英文；中国作者在英文论文里写成拼音，名在前、姓在后（例如「张三」写作 "San Zhang"）。中文论文的元数据是中文。

要求：
- 每条查询 1–5 个词，只放检索词，不要放「我想找」「那篇」「文章」这类话。
- 主题词中英文都写，加上常见的同义说法和缩写。
- 用户提到人名时，人名的各种写法各占一条查询（中文原名、英文「名 姓」写法），再各和主要主题词组合一条。
- 最多 8 条，最可能命中的在前。
- 用户明确说了年份或时间范围才填 year_from / year_to，否则为 null。

只输出一个 JSON 对象，不要别的文字：
{"queries": ["…"], "year_from": null, "year_to": null}"#;

const PICK_SYSTEM: &str = r#"你帮用户在他自己的本地论文库里找论文。下面给你用户的原话和一批候选论文（来自关键词检索，很多并不相关）。挑出符合用户描述的论文。

要求：
- 用户点名的条件都要满足：提到作者就必须是这个人参与的论文（中文名和拼音/英文写法是同一个人，例如「张三」= "San Zhang" = "Zhang San"；作者可能排在任何位置），提到主题就必须是这个主题。
- 按符合程度排序，最符合的在前；明显不符合的不要列。
- 每篇给一句中文理由，说明它哪里符合（例如「李雪明是通讯作者之一，主题是二次电子成像」）。
- 候选里的 matched_page 是按语义最接近的一页（页码和开头的文字），可以作为判断依据。
- 没有符合的就返回空列表。

只输出一个 JSON 对象，不要别的文字：
{"matches": [{"id": 123, "why": "…"}]}"#;

pub fn plan_request(text: &str) -> ChatRequest {
    ChatRequest::new(vec![Message::System(PLAN_SYSTEM.to_string()), Message::User(text.to_string())])
}

/// Candidate metadata as the pick call shows it (one JSON object per line).
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub id: i64,
    pub title: String,
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venue: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(rename = "abstract", skip_serializing_if = "Option::is_none")]
    pub abstract_head: Option<String>,
    /// The page the semantic search matched best: `p.N: text…`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_page: Option<String>,
}

pub fn pick_request(text: &str, candidates: &[Candidate]) -> ChatRequest {
    let lines: Vec<String> = candidates
        .iter()
        .map(|c| serde_json::to_string(c).unwrap_or_default())
        .collect();
    let user = format!("用户的原话：{text}\n\n候选论文（每行一篇）：\n{}", lines.join("\n"));
    ChatRequest::new(vec![Message::System(PICK_SYSTEM.to_string()), Message::User(user)])
}

/// The first JSON object in a reply (tolerates code fences and surrounding prose).
fn first_object(reply: &str) -> std::result::Result<Value, String> {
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

fn year(v: &Value) -> Option<i32> {
    v.as_i64().and_then(|y| i32::try_from(y).ok()).filter(|y| (1000..=9999).contains(y))
}

pub fn parse_plan(reply: &str) -> std::result::Result<Plan, String> {
    let v = first_object(reply)?;
    let Value::Array(qs) = &v["queries"] else {
        return Err("queries: expected a list of strings".into());
    };
    let mut queries: Vec<String> = Vec::new();
    for q in qs {
        let Some(s) = q.as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        if !queries.iter().any(|x| x == s) {
            queries.push(s.to_string());
        }
    }
    queries.truncate(MAX_QUERIES);
    if queries.is_empty() {
        return Err("queries: empty".into());
    }
    let (mut year_from, mut year_to) = (year(&v["year_from"]), year(&v["year_to"]));
    if let (Some(a), Some(b)) = (year_from, year_to)
        && a > b
    {
        (year_from, year_to) = (Some(b), Some(a));
    }
    Ok(Plan { queries, year_from, year_to })
}

/// `(id, why)` best first, keeping only ids from `allowed`, each once.
pub fn parse_pick(reply: &str, allowed: &[i64]) -> std::result::Result<Vec<(i64, String)>, String> {
    let v = first_object(reply)?;
    let Value::Array(ms) = &v["matches"] else {
        return Err("matches: expected a list".into());
    };
    let mut out: Vec<(i64, String)> = Vec::new();
    for m in ms {
        let Some(id) = m["id"].as_i64().or_else(|| m["id"].as_str().and_then(|s| s.trim().parse().ok())) else {
            continue;
        };
        if !allowed.contains(&id) || out.iter().any(|(x, _)| *x == id) {
            continue;
        }
        let why = m["why"].as_str().map(str::trim).unwrap_or("").to_string();
        out.push((id, why));
    }
    Ok(out)
}

/// Reciprocal-rank fusion of ranked id lists, best first.
pub fn fuse(lists: &[Vec<i64>]) -> Vec<i64> {
    let mut score: HashMap<i64, f64> = HashMap::new();
    let mut first_seen: HashMap<i64, usize> = HashMap::new();
    let mut n = 0;
    for list in lists {
        for (rank, id) in list.iter().enumerate() {
            *score.entry(*id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
            first_seen.entry(*id).or_insert_with(|| {
                n += 1;
                n
            });
        }
    }
    let mut ids: Vec<i64> = score.keys().copied().collect();
    ids.sort_by(|a, b| score[b].total_cmp(&score[a]).then(first_seen[a].cmp(&first_seen[b])));
    ids
}

fn head(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

impl Core {
    /// Ask the bulk model once and return its reply text.
    async fn ask_bulk(&self, purpose: &str, req: &ChatRequest) -> Result<String> {
        let mut text = String::new();
        self.gw
            .chat_request(Role::Bulk, purpose, req, |ev| {
                if let ChatEvent::TextDelta(t) = ev {
                    text.push_str(t);
                }
                ControlFlow::Continue(())
            })
            .await?;
        Ok(text)
    }

    /// Ask, parse, and ask once more if the reply could not be read.
    async fn ask_parsed<T>(
        &self,
        purpose: &str,
        req: &ChatRequest,
        parse: impl Fn(&str) -> std::result::Result<T, String>,
    ) -> Result<T> {
        let first = self.ask_bulk(purpose, req).await?;
        match parse(&first) {
            Ok(v) => Ok(v),
            Err(_) => {
                let again = self.ask_bulk(purpose, req).await?;
                parse(&again).map_err(|e| msg(format!("the model's reply could not be read: {e}")))
            }
        }
    }

    /// Hits as found papers (no reasons), in order.
    fn found(&self, hits: Vec<crate::vectors::VectorHit>) -> Result<Vec<FoundPaper>> {
        let ids: Vec<i64> = hits.iter().map(|h| h.work_id).collect();
        let mut by_id: HashMap<i64, WorkSummary> =
            self.store.works().summaries(&ids)?.into_iter().map(|w| (w.id, w.into())).collect();
        Ok(hits
            .into_iter()
            .filter_map(|h| by_id.remove(&h.work_id).map(|work| FoundPaper { work, why: String::new(), page: h.page }))
            .collect())
    }

    /// Papers with a page that looks like this image (PNG or JPEG bytes: a figure, a
    /// screenshot), best first, with the page. One embedding call.
    pub async fn find_by_image(&self, data: Vec<u8>, limit: usize) -> Result<Vec<FoundPaper>> {
        if self.library.embed_version().is_none() {
            return Err(msg("以图搜论文要用语义向量：先保存 Google 的 key 并跑一次扫描"));
        }
        if data.len() > MAX_IMAGE_BYTES {
            return Err(msg("图片太大（超过 10 MB），截一小块再试"));
        }
        let image = paperca_embed::Image::sniff(data).ok_or_else(|| msg("只支持 PNG 和 JPEG 图片"))?;
        let hits = self.library.image_search(image, limit.clamp(1, 30)).await?;
        self.found(hits)
    }

    /// Papers most like this one by meaning (no API call). Works whose title reads the same
    /// (string comparison: a preprint and its journal version, a translation's original title
    /// excepted) come first, marked as possibly another version of the same paper.
    pub fn similar_works(&self, work_id: i64, limit: usize) -> Result<Vec<FoundPaper>> {
        let limit = limit.clamp(1, 30);
        let works = self.store.works();
        let title = works.get(work_id)?.and_then(|d| d.meta.title).unwrap_or_default();
        let mut out: Vec<FoundPaper> = Vec::new();
        if title.chars().count() >= 12 {
            let all = works.list(&paperca_store::ListQuery { offset: 0, limit: 100_000, ..Default::default() })?;
            for w in all.items.into_iter().filter(|w| w.id != work_id) {
                if let Some(t) = &w.title
                    && paperca_meta::title_similarity(&title, t) >= SAME_TITLE
                {
                    out.push(FoundPaper { work: w.into(), why: "标题几乎相同，可能是同一篇的另一个版本".into(), page: None });
                }
            }
        }
        let hits = self.library.similar_works(work_id, limit + out.len())?;
        for p in self.found(hits)? {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|o| o.work.id == p.work.id) {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// The quick first answer while [`Core::find_papers`] runs: works nearest to the sentence by
    /// meaning alone (one embedding call, about a second or two), no reasons. Empty without
    /// semantic vectors.
    pub async fn find_quick(&self, text: &str, limit: usize) -> Result<Vec<FoundPaper>> {
        let hits = self.library.vector_search(text.trim(), limit.clamp(1, 30)).await?;
        self.found(hits)
    }

    /// Find papers in the library that fit a sentence (see the module docs).
    pub async fn find_papers(&self, text: &str, limit: usize) -> Result<FindResult> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(FindResult { items: vec![], queries: vec![], candidates: 0 });
        }
        if self.gw.usable_choice(Role::Bulk).is_none() {
            return Err(msg("没有可用的批量模型：先在设置里给「批量」角色选模型并保存 key"));
        }
        let plan_req = plan_request(text);
        let (plan, vec_hits) = tokio::join!(
            self.ask_parsed(PURPOSE_PLAN, &plan_req, parse_plan),
            self.library.vector_search(text, VECTOR_HITS)
        );
        let plan = plan?;
        let vec_hits = vec_hits.unwrap_or_else(|e| {
            tracing::warn!("vector search: {e}");
            Vec::new()
        });
        let vec_page: HashMap<i64, i64> = vec_hits.iter().filter_map(|h| h.page.map(|p| (h.work_id, p))).collect();

        let index = self.library.index()?;
        let mut lists = Vec::new();
        for q in &plan.queries {
            let res = index.search(&SearchQuery {
                text: q.clone(),
                year_from: plan.year_from,
                year_to: plan.year_to,
                limit: HITS_PER_QUERY,
                offset: 0,
            })?;
            lists.push(res.hits.into_iter().map(|h| h.work_id).collect::<Vec<_>>());
        }
        if !vec_hits.is_empty() {
            let ids: Vec<i64> = vec_hits.iter().map(|h| h.work_id).collect();
            for _ in 0..VECTOR_WEIGHT {
                lists.push(ids.clone());
            }
        }
        let mut ids = fuse(&lists);
        ids.truncate(MAX_CANDIDATES);

        let works = self.store.works();
        let mut candidates = Vec::with_capacity(ids.len());
        for id in &ids {
            let Some(d) = works.get(*id)? else { continue };
            let m = &d.meta;
            let mut authors: Vec<String> = d.authors.iter().map(|a| a.display_name.clone()).collect();
            if authors.len() > MAX_AUTHORS {
                let more = authors.len() - MAX_AUTHORS;
                authors.truncate(MAX_AUTHORS);
                authors.push(format!("…另有 {more} 位"));
            }
            candidates.push(Candidate {
                id: *id,
                title: m.title.clone().unwrap_or_default(),
                authors,
                year: m.year,
                venue: m.venue.clone(),
                keywords: m.keywords.clone(),
                abstract_head: m.abstract_text.as_deref().map(|a| head(a, ABSTRACT_HEAD)),
                matched_page: vec_page.get(id).and_then(|p| {
                    let sha = d.primary_blob_sha.as_deref()?;
                    let pages = crate::pipeline::read_pages_any(&self.library.parsed_dir(), sha)?;
                    let t = pages.iter().find(|(n, _)| i64::from(*n) == *p)?.1.trim().to_string();
                    (!t.is_empty()).then(|| format!("p.{p}: {}", head(&t, PAGE_EXCERPT)))
                }),
            });
        }
        if candidates.is_empty() {
            return Ok(FindResult { items: vec![], queries: plan.queries, candidates: 0 });
        }

        let allowed: Vec<i64> = candidates.iter().map(|c| c.id).collect();
        let picked = self
            .ask_parsed(PURPOSE_PICK, &pick_request(text, &candidates), |r| parse_pick(r, &allowed))
            .await?;
        let picked: Vec<(i64, String)> = picked.into_iter().take(limit.max(1)).collect();
        let pids: Vec<i64> = picked.iter().map(|p| p.0).collect();
        let mut by_id: HashMap<i64, WorkSummary> =
            works.summaries(&pids)?.into_iter().map(|w| (w.id, w.into())).collect();
        let items = picked
            .into_iter()
            .filter_map(|(id, why)| by_id.remove(&id).map(|work| FoundPaper { work, why, page: vec_page.get(&id).copied() }))
            .collect();
        Ok(FindResult { items, queries: plan.queries, candidates: candidates.len() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_is_read_and_cleaned() {
        let reply = "好的：\n```json\n{\"queries\": [\"李雪明 二次电子\", \"Xueming Li\", \" \", \"Xueming Li\", \"secondary electron\"], \"year_from\": 2023, \"year_to\": 2020}\n```";
        let p = parse_plan(reply).unwrap();
        assert_eq!(p.queries, ["李雪明 二次电子", "Xueming Li", "secondary electron"]);
        assert_eq!((p.year_from, p.year_to), (Some(2020), Some(2023)));
        assert!(parse_plan("{\"queries\": []}").is_err());
        assert!(parse_plan("no json").is_err());
        let many = format!("{{\"queries\": [{}]}}", (0..20).map(|i| format!("\"q{i}\"")).collect::<Vec<_>>().join(","));
        assert_eq!(parse_plan(&many).unwrap().queries.len(), MAX_QUERIES);
    }

    #[test]
    fn pick_keeps_only_candidate_ids_once() {
        let reply = r#"{"matches": [{"id": 141, "why": "李雪明是作者"}, {"id": "132", "why": "同一主题"}, {"id": 999, "why": "编的"}, {"id": 141, "why": "重复"}, {"why": "没有 id"}]}"#;
        let got = parse_pick(reply, &[132, 141, 151]).unwrap();
        assert_eq!(got, [(141, "李雪明是作者".to_string()), (132, "同一主题".to_string())]);
        assert!(parse_pick(r#"{"matches": []}"#, &[1]).unwrap().is_empty());
        assert!(parse_pick("[]", &[1]).is_err());
    }

    #[test]
    fn fusion_rewards_agreement() {
        let fused = fuse(&[vec![1, 2, 3], vec![3, 4], vec![3, 1]]);
        assert_eq!(fused[0], 3);
        assert_eq!(fused[1], 1);
        assert_eq!(fused.len(), 4);
    }

    #[test]
    fn requests_carry_no_sampling_parameters() {
        let c = Candidate { id: 1, title: "T".into(), authors: vec!["A B".into()], year: Some(2020), venue: None, keywords: vec![], abstract_head: None, matched_page: None };
        for r in [plan_request("找李雪明的文章"), pick_request("找李雪明的文章", &[c])] {
            let s = paperca_llm::build_body("m", &r).to_string();
            assert!(!s.contains("temperature") && !s.contains("top_p"), "{s}");
            assert!(r.tools.is_empty());
        }
    }
}
