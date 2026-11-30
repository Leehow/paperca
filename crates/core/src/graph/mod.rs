//! Pipeline stage `graph` (DESIGN §9): the knowledge graph over the library.
//!
//! 1. **cites** edges: the OpenAlex reference lists of the works, matched to works in the
//!    library by OpenAlex id (free, rebuilt every run);
//! 2. **similar** edges: each work's nearest works by semantic vectors (local, free);
//! 3. **paper cards**: once per work, the `bulk` model reads title, abstract and first pages and
//!    writes a structured card (question, approach, materials, findings, concepts), cached per
//!    model and prompt version;
//! 4. **concepts**: names equal after case and spacing are one concept; names whose vectors
//!    are close are put to the model, which says which are the same thing and picks the name;
//! 5. **topics**: communities ([`louvain`]) of the cites + similar graph, each named by the
//!    model from its titles and concepts; a topic whose members did not change keeps its name.
//!
//! Meaning (what a paper is about, which concepts are the same, what a topic is called) is
//! decided by the model; the code only matches identifiers, measures vectors and clusters.

pub mod louvain;
pub mod query;

use crate::extract::ExtractModel;
use crate::library::Library;
use crate::pipeline::{Report, Reporter, RunOptions, Stage, front_path, read_pages_any};
use crate::Result;
use futures::StreamExt;
use paperca_embed::{EmbedInput, doc_text};
use paperca_llm::{ChatRequest, Message};
use paperca_store::{CardTask, NewTopic};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Prompt version of the paper cards; a different one writes them again.
pub const CARD_PROMPT_VERSION: &str = "card-v1";
/// Nearest works kept as similar edges, and the similarity they need.
pub const SIMILAR_K: usize = 5;
pub const SIMILAR_MIN: f32 = 0.85;
/// Concept names closer than this (cosine) are asked about as possibly the same concept.
pub const CONCEPT_CANDIDATE_MIN: f32 = 0.88;
/// Topics smaller than this are not named (they are left without a topic).
pub const MIN_TOPIC_SIZE: usize = 3;
/// Text of a work shown to the model for its card, in chars.
const CARD_TEXT_CHARS: usize = 8000;
const CARD_CONCURRENCY: usize = 4;
pub const PURPOSE_CARD: &str = "paper_card";
pub const PURPOSE_CONCEPTS: &str = "concept_merge";
pub const PURPOSE_TOPIC: &str = "topic_name";

/// Concept kinds a card may use.
pub const CONCEPT_KINDS: &[&str] = &["method", "technique", "instrument", "task", "dataset", "organism", "material", "other"];

const CARD_SYSTEM: &str = r#"你为一个个人论文库给每篇论文写一张「论文卡」：用几句话说清它研究什么、怎么做、得到什么，并列出关键概念，供检索、比较和画知识图谱用。

规则：
- 只依据给出的文本，不凭记忆补充；文本里没有的就写 null 或空列表。
- question、approach、materials、findings 用中文，简洁（每条不超过 60 个字）。
- concepts 列 3–10 个这篇论文的关键概念：方法、技术、仪器、研究任务、数据集、物种或样本、材料。名字用论文里的叫法（英文论文用英文术语，中文论文用中文术语），不要写泛泛的词（如「研究」「方法」「结构」）。
- kind 只能是 method、technique、instrument、task、dataset、organism、material、other 之一。

只输出一个 JSON 对象：
{"question": "…", "approach": "…", "materials": "…" 或 null, "findings": ["…"], "concepts": [{"name": "…", "kind": "…"}]}"#;

const CONCEPT_SYSTEM: &str = r#"下面是论文库里的一些概念名，按名字相近分成了几组候选。判断每组里哪些其实是同一个东西（同一方法、技术、样本……的不同写法、缩写、单复数、中英文），给它们选一个规范名（常用、完整的那个写法）。不是同一个东西的不要合并，例如「cryo-ET」和「cryo-EM」不同，「subtomogram averaging」和「single particle analysis」不同。

只输出一个 JSON 对象，只列要合并的（每组至少两个 id）：
{"merges": [{"ids": [1, 2], "name": "规范名"}]}"#;

const TOPIC_SYSTEM: &str = r#"下面是个人论文库里被聚成一组的论文（标题）和它们最常见的概念。给这组论文起一个研究主题名，并用一句话说明这组论文在做什么。

要求：主题名用中文，不超过 14 个字，具体（例如「组织样品的冷冻 FIB 减薄」，而不是「冷冻电镜」）；说明不超过 50 个字。

只输出一个 JSON 对象：{"name": "…", "description": "…"}"#;

fn first_object(reply: &str) -> Option<Value> {
    let mut rest = reply;
    while let Some(i) = rest.find('{') {
        let mut it = serde_json::Deserializer::from_str(&rest[i..]).into_iter::<Value>();
        if let Some(Ok(v @ Value::Object(_))) = it.next() {
            return Some(v);
        }
        rest = &rest[i + 1..];
    }
    None
}

fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// A card's concepts, cleaned: known kinds only, non-empty names, each once.
pub fn card_concepts(card: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for c in card["concepts"].as_array().into_iter().flatten() {
        let name = c["name"].as_str().map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let kind = c["kind"].as_str().map(str::trim).filter(|k| CONCEPT_KINDS.contains(k)).unwrap_or("other");
        if name.chars().count() < 2 || name.chars().count() > 80 {
            continue;
        }
        if !out.iter().any(|(n, k)| n.eq_ignore_ascii_case(&name) && k == kind) {
            out.push((name, kind.to_string()));
        }
    }
    out.truncate(12);
    out
}

/// Whether a reply is a usable card.
pub fn parse_card(reply: &str) -> Option<Value> {
    let v = first_object(reply)?;
    (v["question"].is_string() || v["approach"].is_string() || v["concepts"].is_array()).then_some(v)
}

/// `[(ids, name)]` merges, keeping ids from `allowed` and groups of two or more.
pub fn parse_merges(reply: &str, allowed: &HashSet<i64>) -> Vec<(Vec<i64>, String)> {
    let Some(v) = first_object(reply) else { return Vec::new() };
    let mut out = Vec::new();
    for m in v["merges"].as_array().into_iter().flatten() {
        let mut ids: Vec<i64> = m["ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).filter(|i| allowed.contains(i)).collect();
        ids.sort_unstable();
        ids.dedup();
        let name = m["name"].as_str().map(str::trim).unwrap_or("").to_string();
        if ids.len() >= 2 && !name.is_empty() {
            out.push((ids, name));
        }
    }
    out
}

/// Concepts the same after case and spacing: `[(canonical id, others)]`.
fn same_written(concepts: &[(i64, String, Option<String>)]) -> Vec<(i64, Vec<i64>)> {
    let key = |n: &str| n.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let mut groups: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
    for (id, name, kind) in concepts {
        groups.entry((key(name), kind.clone().unwrap_or_default())).or_default().push(*id);
    }
    groups.into_values().filter(|g| g.len() > 1).map(|mut g| (g.remove(0), g)).collect()
}

fn members_key(members: &[i64]) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    members.hash(&mut h);
    format!("{:016x}-{}", h.finish(), members.len())
}

fn f32s(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

impl Library {
    fn bulk(&self) -> Option<Arc<dyn ExtractModel>> {
        let m = self.extract_deps().model?;
        m.model_id().map(|_| m)
    }

    async fn ask(&self, m: &dyn ExtractModel, purpose: &'static str, system: &str, user: String) -> Option<Value> {
        let req = ChatRequest::new(vec![Message::System(system.to_string()), Message::User(user)]);
        for _ in 0..2 {
            match m.complete_for(purpose, &req).await {
                Ok(r) => {
                    if let Some(v) = first_object(&r) {
                        return Some(v);
                    }
                }
                Err(e) => {
                    tracing::warn!("{purpose}: {e}");
                    return None;
                }
            }
        }
        None
    }

    fn card_text(&self, t: &CardTask) -> String {
        let parsed = self.parsed_dir();
        let body = t
            .primary_sha
            .as_deref()
            .and_then(|sha| {
                std::fs::read_to_string(front_path(&parsed, sha))
                    .ok()
                    .filter(|f| !f.trim().is_empty())
                    .or_else(|| read_pages_any(&parsed, sha).map(|p| p.into_iter().take(3).map(|(_, x)| x).collect::<Vec<_>>().join("\n")))
            })
            .unwrap_or_default();
        let mut s = format!("标题：{}\n", t.title);
        if let Some(a) = t.abstract_text.as_deref().filter(|a| !a.trim().is_empty()) {
            s.push_str(&format!("摘要：{a}\n"));
        }
        s.push_str("\n--- 正文开头 ---\n");
        s.push_str(&body);
        truncate(&s, CARD_TEXT_CHARS)
    }

    async fn make_cards(&self, rep: &Reporter, r: &mut Report) -> Result<()> {
        let Some(m) = self.bulk() else { return Ok(()) };
        let model = m.model_id().unwrap_or_default();
        let tasks = self.store.graph().card_queue(&model, CARD_PROMPT_VERSION)?;
        if tasks.is_empty() {
            return Ok(());
        }
        let total = tasks.len();
        rep.progress(Stage::Graph, 0, total, Some("论文卡".into()));
        let mut stream = futures::stream::iter(tasks)
            .map(|t| {
                let (lib, m) = (self.clone(), m.clone());
                async move {
                    if lib.cancelled() {
                        return (t, None);
                    }
                    let text = lib.card_text(&t);
                    let card = lib.ask(m.as_ref(), PURPOSE_CARD, CARD_SYSTEM, text).await.filter(|v| parse_card(&v.to_string()).is_some());
                    (t, card)
                }
            })
            .buffer_unordered(CARD_CONCURRENCY);
        let mut done = 0;
        while let Some((t, card)) = stream.next().await {
            done += 1;
            rep.progress(Stage::Graph, done, total, Some("论文卡".into()));
            let Some(card) = card else { continue };
            let concepts = card_concepts(&card);
            self.store.graph().put_card(t.work_id, &model, CARD_PROMPT_VERSION, &card.to_string(), &concepts)?;
            r.cards += 1;
        }
        Ok(())
    }

    async fn merge_concepts(&self, r: &mut Report) -> Result<()> {
        let g = self.store.graph();
        // 1. written the same
        let all: Vec<(i64, String, Option<String>)> = g.unmerged_concepts()?.into_iter().map(|(i, n, k, _)| (i, n, k)).collect();
        for (canon, others) in same_written(&all) {
            let name = all.iter().find(|c| c.0 == canon).map(|c| c.1.clone()).unwrap_or_default();
            g.merge_concepts(canon, &name, &others)?;
            r.concepts_merged += others.len();
        }
        // 2. close by meaning: vectors of the names, candidate groups, the model decides
        let (Some(e), Some(m)) = (self.embedder(), self.bulk()) else { return Ok(()) };
        let mut rows = g.unmerged_concepts()?;
        let missing: Vec<usize> = rows.iter().enumerate().filter(|(_, c)| c.3.is_none()).map(|(i, _)| i).collect();
        for chunk in missing.chunks(paperca_embed::BATCH) {
            let inputs: Vec<EmbedInput> =
                chunk.iter().map(|i| EmbedInput { text: Some(doc_text(&rows[*i].1, rows[*i].2.as_deref().unwrap_or(""))), image: None }).collect();
            match e.embed(&inputs).await {
                Ok(out) => {
                    for (i, v) in chunk.iter().zip(out.vectors) {
                        let b = bytes(&v);
                        g.set_concept_vector(rows[*i].0, &b)?;
                        rows[*i].3 = Some(b);
                    }
                }
                Err(err) => {
                    tracing::warn!("concept vectors: {err}");
                    return Ok(());
                }
            }
        }
        let vecs: Vec<(i64, &str, String, Vec<f32>)> = rows
            .iter()
            .filter_map(|(id, n, k, v)| v.as_ref().map(|v| (*id, n.as_str(), k.clone().unwrap_or_default(), f32s(v))))
            .collect();
        // Union of close pairs of the same kind.
        let mut parent: HashMap<i64, i64> = vecs.iter().map(|v| (v.0, v.0)).collect();
        fn find(p: &mut HashMap<i64, i64>, x: i64) -> i64 {
            let px = p[&x];
            if px == x {
                return x;
            }
            let r = find(p, px);
            p.insert(x, r);
            r
        }
        for i in 0..vecs.len() {
            for j in i + 1..vecs.len() {
                if vecs[i].2 != vecs[j].2 {
                    continue;
                }
                let s: f32 = vecs[i].3.iter().zip(&vecs[j].3).map(|(a, b)| a * b).sum();
                if s >= CONCEPT_CANDIDATE_MIN {
                    let (a, b) = (find(&mut parent, vecs[i].0), find(&mut parent, vecs[j].0));
                    if a != b {
                        parent.insert(a.max(b), a.min(b));
                    }
                }
            }
        }
        let mut groups: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for v in &vecs {
            let root = find(&mut parent, v.0);
            groups.entry(root).or_default().push(v.0);
        }
        let groups: Vec<Vec<i64>> = groups.into_values().filter(|g| g.len() > 1 && g.len() <= 12).collect();
        let name_of: HashMap<i64, &str> = vecs.iter().map(|v| (v.0, v.1)).collect();
        for batch in groups.chunks(25) {
            let text: String = batch
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let items: Vec<String> = g.iter().map(|id| format!("{{\"id\": {id}, \"name\": {}}}", serde_json::to_string(name_of[id]).unwrap_or_default())).collect();
                    format!("第 {} 组：[{}]", i + 1, items.join(", "))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let allowed: HashSet<i64> = batch.iter().flatten().copied().collect();
            let Some(v) = self.ask(m.as_ref(), PURPOSE_CONCEPTS, CONCEPT_SYSTEM, text).await else { continue };
            for (ids, name) in parse_merges(&v.to_string(), &allowed) {
                g.merge_concepts(ids[0], &name, &ids[1..])?;
                r.concepts_merged += ids.len() - 1;
            }
        }
        Ok(())
    }

    fn build_edges(&self, r: &mut Report) -> Result<()> {
        let g = self.store.graph();
        let oa: HashMap<String, i64> = g.openalex_ids()?.into_iter().collect();
        let mut cites: Vec<(i64, i64, f64)> = Vec::new();
        for (w, refs) in g.openalex_references()? {
            let mut seen = HashSet::new();
            for id in refs {
                if let Some(&dst) = oa.get(&id)
                    && dst != w
                    && seen.insert(dst)
                {
                    cites.push((w, dst, 1.0));
                }
            }
        }
        g.replace_edges("cites", "openalex", &cites)?;
        r.graph_cites = cites.len();

        let mut similar: BTreeMap<(i64, i64), f64> = BTreeMap::new();
        if self.embed_version().is_some() {
            for id in self.store.works().ids()? {
                for h in self.similar_works(id, SIMILAR_K)? {
                    if h.score >= SIMILAR_MIN {
                        let key = (id.min(h.work_id), id.max(h.work_id));
                        let e = similar.entry(key).or_insert(0.0);
                        *e = e.max(f64::from(h.score));
                    }
                }
            }
        }
        let similar: Vec<(i64, i64, f64)> = similar.into_iter().map(|((a, b), w)| (a, b, w)).collect();
        g.replace_edges("similar", "embedding", &similar)?;
        r.graph_similar = similar.len();
        Ok(())
    }

    async fn build_topics(&self, r: &mut Report) -> Result<()> {
        let g = self.store.graph();
        let edges: Vec<(i64, i64, f64)> = g
            .all_edges()?
            .into_iter()
            .map(|e| (e.src, e.dst, if e.kind == "similar" { e.weight } else { 1.0 }))
            .collect();
        let comms: Vec<Vec<i64>> = louvain::communities(&edges).into_iter().filter(|c| c.len() >= MIN_TOPIC_SIZE).collect();
        let m = self.bulk();
        let mut topics: Vec<NewTopic> = Vec::new();
        for members in comms {
            let key = members_key(&members);
            if let Some((name, description)) = g.topic_by_key(&key)? {
                topics.push(NewTopic { name, description, members, members_key: key });
                continue;
            }
            let mut name = None;
            if let Some(m) = &m {
                let works = self.store.works().summaries(&members)?;
                let titles: Vec<String> = works.iter().take(20).filter_map(|w| w.title.clone()).map(|t| format!("- {t}")).collect();
                let mut freq: HashMap<String, usize> = HashMap::new();
                for w in &members {
                    for c in g.concepts_of(*w)? {
                        *freq.entry(c.name).or_default() += 1;
                    }
                }
                let mut top: Vec<(String, usize)> = freq.into_iter().collect();
                top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                let concepts: Vec<String> = top.into_iter().take(12).map(|(n, k)| format!("{n}（{k} 篇）")).collect();
                let user = format!("论文（共 {} 篇，列出前 {} 篇）：\n{}\n\n常见概念：{}", members.len(), titles.len(), titles.join("\n"), concepts.join("、"));
                if let Some(v) = self.ask(m.as_ref(), PURPOSE_TOPIC, TOPIC_SYSTEM, user).await {
                    let n = v["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| truncate(s, 20));
                    let d = v["description"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| truncate(s, 80));
                    name = n.map(|n| (n, d));
                }
            }
            let (name, description) = name.unwrap_or_else(|| (format!("主题 {}", topics.len() + 1), None));
            topics.push(NewTopic { name, description, members, members_key: key });
        }
        r.topics = topics.len();
        g.replace_topics(&topics)?;
        Ok(())
    }

    /// Only the stage `graph` (catching up, or after changing a prompt).
    pub async fn run_graph(&self, on_progress: impl Fn(crate::Progress) + Send + Sync + 'static) -> Result<Report> {
        use std::sync::atomic::Ordering;
        if self.shared.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(crate::Error::Msg("a scan is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = crate::pipeline::RunGuard(self.shared.clone());
        let rep = Reporter::new(self.shared.clone(), on_progress, || {});
        let mut r = Report::default();
        self.stage_graph(&RunOptions::default(), &rep, &mut r).await?;
        rep.progress(Stage::Done, 1, 1, None);
        Ok(r)
    }

    pub(crate) async fn stage_graph(&self, _opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        rep.progress(Stage::Graph, 0, 1, Some("引用和相似".into()));
        self.build_edges(r)?;
        if !self.cancelled() {
            self.make_cards(rep, r).await?;
        }
        if !self.cancelled() && r.cards > 0 {
            self.merge_concepts(r).await?;
        }
        if !self.cancelled() {
            self.build_topics(r).await?;
        }
        rep.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_and_concepts_are_cleaned() {
        let reply = r#"好的 {"question": "如何减薄组织", "approach": "cryo-FIB", "findings": ["可行"],
            "concepts": [{"name": " cryo-FIB  milling ", "kind": "technique"}, {"name": "Cryo-FIB milling", "kind": "technique"},
                         {"name": "x", "kind": "method"}, {"name": "HPF", "kind": "nonsense"}]}"#;
        let v = parse_card(reply).unwrap();
        assert_eq!(card_concepts(&v), [("cryo-FIB milling".to_string(), "technique".to_string()), ("HPF".into(), "other".into())]);
        assert!(parse_card("no json").is_none());
    }

    #[test]
    fn merges_keep_known_ids_and_real_groups() {
        let allowed: HashSet<i64> = [1, 2, 3].into_iter().collect();
        let m = parse_merges(r#"{"merges": [{"ids": [2, 1, 9], "name": "cryo-ET"}, {"ids": [3], "name": "x"}, {"ids": [1, 3], "name": ""}]}"#, &allowed);
        assert_eq!(m, [(vec![1, 2], "cryo-ET".to_string())]);
    }

    #[test]
    fn same_written_concepts_group_by_kind() {
        let c = vec![(1, "Cryo-ET".into(), Some("technique".into())), (2, "cryo ET".into(), Some("technique".into())), (3, "cryo-et".into(), Some("task".into()))];
        assert_eq!(same_written(&c), [(1, vec![2])]);
    }

    #[test]
    fn members_key_depends_on_members_only() {
        assert_eq!(members_key(&[1, 2, 3]), members_key(&[1, 2, 3]));
        assert_ne!(members_key(&[1, 2, 3]), members_key(&[1, 2, 4]));
    }
}
