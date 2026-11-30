//! Pipeline stage `fields` (DESIGN §9.5): a discipline and a sub-field for each work.
//!
//! The `bulk` model chooses. The top discipline must be one of [`DISCIPLINES`] (a closed set
//! handed to the model); the sub-field is a Chinese name the model writes freely. The prompt
//! includes the sub-field names already in the library and asks the model to reuse one when it
//! fits. After the batch, one more call merges names the model says are the same sub-field.
//! The code checks that a reply is well-formed and that the discipline is one of the choices.
//! It never decides a discipline from the title.

use crate::extract::ExtractModel;
use crate::library::Library;
use crate::pipeline::{Report, Reporter, RunOptions, Stage, front_path, read_pages_any};
use crate::Result;
use futures::StreamExt;
use paperca_llm::{ChatRequest, Message};
use paperca_store::{FieldTask, SubfieldCount};
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Prompt version. A different one classifies every work again.
pub const FIELD_PROMPT_VERSION: &str = "fields-v1";
/// `llm_calls.purpose` of one work's classification.
pub const PURPOSE_FIELD: &str = "work_field";
/// `llm_calls.purpose` of the pass that merges duplicate sub-field names.
pub const PURPOSE_FIELD_NORM: &str = "field_normalize";

/// How many works are classified at once. Each call sees the names stored so far; a few in
/// flight may still invent the same new name, and the merge pass folds those.
const FIELD_CONCURRENCY: usize = 4;
/// Characters of title, abstract and opening sent for one work.
const FIELD_TEXT_CHARS: usize = 4000;
/// Sub-field names listed in one prompt (most used first).
const MAX_KNOWN_NAMES: usize = 160;
/// The UI's bucket for a work that has no row yet. Not a discipline the model may pick as a
/// sub-field, or the tree could not tell the two apart.
const UNCLASSIFIED: &str = "未分类";

/// Top disciplines the model must copy exactly. Adding one is a prompt change: bump
/// [`FIELD_PROMPT_VERSION`] so existing rows are redone.
pub const DISCIPLINES: &[&str] = &[
    "数学",
    "物理学",
    "化学",
    "天文学",
    "地球科学",
    "生物学",
    "医学",
    "农学",
    "计算机科学",
    "工程",
    "材料科学",
    "环境科学",
    "心理学",
    "经济学",
    "管理学",
    "社会科学",
    "人文学",
    "其他",
];

/// One work's classification, as the sidebar tree reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkField {
    pub work_id: i64,
    pub discipline: String,
    pub subfield: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldLabel {
    pub discipline: String,
    pub subfield: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubfieldMerge {
    pub discipline: String,
    pub from: Vec<String>,
    pub name: String,
}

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

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'))
}

fn canon_discipline(s: &str) -> Option<&'static str> {
    let t = s.trim();
    DISCIPLINES.iter().copied().find(|d| *d == t)
}

fn clean_subfield(raw: &str) -> Option<String> {
    let s = collapse_ws(raw);
    let n = s.chars().count();
    if !(2..=20).contains(&n) || s == UNCLASSIFIED || !has_han(&s) {
        return None;
    }
    Some(s)
}

/// The system prompt: the closed discipline list, and the sub-field names to reuse.
/// `(sub-field, from, to)`: a sub-field name found under several disciplines moves to the one
/// with most papers (ties: the first listed, i.e. the more used row first).
fn subfield_moves(rows: &[SubfieldCount]) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for r in rows {
        if r.subfield == UNCLASSIFIED || seen.contains(&r.subfield.as_str()) {
            continue;
        }
        seen.push(&r.subfield);
        let mut under: Vec<&SubfieldCount> = rows.iter().filter(|x| x.subfield == r.subfield).collect();
        if under.len() < 2 {
            continue;
        }
        under.sort_by_key(|x| std::cmp::Reverse(x.works));
        let to = under[0].discipline.clone();
        for x in &under[1..] {
            out.push((r.subfield.clone(), x.discipline.clone(), to.clone()));
        }
    }
    out
}

pub(crate) fn field_system(existing: &[(String, String)]) -> String {
    let list = DISCIPLINES.iter().map(|d| format!("- {d}")).collect::<Vec<_>>().join("\n");
    let known = known_block(existing);
    format!(
        r#"你为个人论文库给一篇作品标注学科，供侧栏按学科浏览。只依据给出的标题、期刊和摘要，不凭记忆补充库里没有的事实。

一级学科必须从下面这份封闭清单里选一个，原样照抄，不要改字、不要自造：
{list}

子领域用中文，具体到这个库里有用的粒度（例如「结构生物学」「机器学习」），2 到 12 个字。不要和一级学科用同一个词，也不要写「未分类」。
{known}

只输出一个 JSON 对象，不要写别的：
{{"discipline": "生物学", "subfield": "结构生物学"}}"#
    )
}

fn known_block(existing: &[(String, String)]) -> String {
    if existing.is_empty() {
        return "库里还没有子领域。请用中文起一个具体的名字。".into();
    }
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut n = 0;
    for (d, s) in existing {
        if n >= MAX_KNOWN_NAMES {
            break;
        }
        n += 1;
        if let Some(g) = groups.iter_mut().find(|(name, _)| name == d) {
            if g.1.len() < 40 {
                g.1.push(s.clone());
            }
        } else {
            groups.push((d.clone(), vec![s.clone()]));
        }
    }
    let mut lines = vec!["库里已有的子领域如下。和其中某一个是同一子领域时，必须原样复用那个名字，不要另起一个意思相同的新名字：".to_string()];
    for (d, names) in groups {
        lines.push(format!("- {d}：{}", names.join("、")));
    }
    lines.join("\n")
}

/// The user message for one work. `opening` is the start of the text when there is no abstract.
pub(crate) fn field_user(title: &str, year: Option<i32>, venue: Option<&str>, abstract_text: Option<&str>, opening: Option<&str>) -> String {
    let mut s = format!("标题：{title}\n");
    if let Some(y) = year {
        s.push_str(&format!("年份：{y}\n"));
    }
    if let Some(v) = venue.map(str::trim).filter(|v| !v.is_empty()) {
        s.push_str(&format!("期刊：{v}\n"));
    }
    if let Some(a) = abstract_text.map(str::trim).filter(|a| !a.is_empty()) {
        s.push_str(&format!("摘要：{a}\n"));
    }
    if let Some(o) = opening.map(str::trim).filter(|o| !o.is_empty()) {
        s.push_str("\n正文开头：\n");
        s.push_str(o);
    }
    truncate(&s, FIELD_TEXT_CHARS)
}

/// A usable classification, or `None` when the reply is not one (unknown discipline, empty or
/// non-Chinese sub-field, no JSON).
pub(crate) fn parse_field(reply: &str) -> Option<FieldLabel> {
    let v = first_object(reply)?;
    let discipline = canon_discipline(v["discipline"].as_str()?)?.to_string();
    let subfield = clean_subfield(v["subfield"].as_str()?)?;
    if subfield == discipline {
        return None;
    }
    Some(FieldLabel { discipline, subfield })
}

/// The stored spelling when `subfield` is the same string as one already used in `discipline`
/// (whitespace collapsed). A different string is returned as written: sameness of meaning is
/// the model's job, not a fuzzy match here.
pub(crate) fn reuse_subfield(discipline: &str, subfield: &str, existing: &[(String, String)]) -> String {
    let want = collapse_ws(subfield);
    existing
        .iter()
        .find(|(d, s)| d == discipline && collapse_ws(s) == want)
        .map(|(_, s)| s.clone())
        .unwrap_or(want)
}

fn stored_name<'a>(discipline: &str, raw: &str, existing: &'a [(String, String)]) -> Option<&'a str> {
    let want = collapse_ws(raw);
    existing.iter().find(|(d, s)| d == discipline && collapse_ws(s) == want).map(|(_, s)| s.as_str())
}

/// Merges whose names all exist for that discipline, and whose canonical name is one of them.
pub(crate) fn parse_subfield_merges(reply: &str, existing: &[(String, String)]) -> Vec<SubfieldMerge> {
    let Some(v) = first_object(reply) else { return Vec::new() };
    let mut out = Vec::new();
    for m in v["merges"].as_array().into_iter().flatten() {
        let Some(discipline) = m["discipline"].as_str().and_then(canon_discipline) else { continue };
        let mut from: Vec<String> = Vec::new();
        for raw in m["from"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(name) = stored_name(discipline, raw, existing)
                && !from.iter().any(|s| s == name)
            {
                from.push(name.to_string());
            }
        }
        let Some(name) = m["name"].as_str().and_then(|raw| stored_name(discipline, raw, existing)) else { continue };
        if from.len() >= 2 && from.iter().any(|s| s == name) {
            out.push(SubfieldMerge { discipline: discipline.to_string(), from, name: name.to_string() });
        }
    }
    out
}

const NORM_SYSTEM: &str = r#"下面是个人论文库里每个一级学科已经在用的子领域名。判断哪些其实是同一个子领域的不同写法（简称、多一个字或少一个字、语序不同），选一个已有的名字做规范名。意思不同的不要合并，例如「结构生物学」和「冷冻电镜」不是同一个子领域，「机器学习」和「科学可视化」也不是。

只输出一个 JSON 对象。from 和 name 都必须是上面出现过的名字，name 必须是 from 里的一个。没有要合并的就让 merges 为空：
{"merges": [{"discipline": "生物学", "from": ["结构生物", "结构生物学"], "name": "结构生物学"}]}"#;

fn names_of(rows: &[SubfieldCount]) -> Vec<(String, String)> {
    rows.iter().map(|s| (s.discipline.clone(), s.subfield.clone())).collect()
}

fn normalize_user(existing: &[(String, String)]) -> String {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (d, s) in existing {
        if let Some(g) = groups.iter_mut().find(|(name, _)| name == d) {
            g.1.push(s.clone());
        } else {
            groups.push((d.clone(), vec![s.clone()]));
        }
    }
    let body = groups.iter().map(|(d, names)| format!("- {d}：{}", names.join("、"))).collect::<Vec<_>>().join("\n");
    format!("各一级学科下现有的子领域名：\n{body}")
}

impl Library {
    fn fields_model(&self) -> Option<Arc<dyn ExtractModel>> {
        let m = self.extract_deps().model?;
        m.model_id().map(|_| m)
    }

    fn opening_text(&self, sha: Option<&str>) -> String {
        let Some(sha) = sha else { return String::new() };
        let parsed = self.parsed_dir();
        std::fs::read_to_string(front_path(&parsed, sha))
            .ok()
            .filter(|f| !f.trim().is_empty())
            .or_else(|| read_pages_any(&parsed, sha).map(|p| p.into_iter().take(2).map(|(_, t)| t).collect::<Vec<_>>().join("\n")))
            .unwrap_or_default()
    }

    fn work_text(&self, t: &FieldTask) -> String {
        let thin = t.abstract_text.as_deref().map(|s| s.trim().chars().count()).unwrap_or(0) < 40;
        let opening = thin.then(|| self.opening_text(t.primary_sha.as_deref())).filter(|s| !s.trim().is_empty());
        field_user(&t.title, t.year, t.venue.as_deref(), t.abstract_text.as_deref(), opening.as_deref())
    }

    async fn complete_field(&self, m: &dyn ExtractModel, system: &str, user: String) -> Option<FieldLabel> {
        let req = ChatRequest::new(vec![Message::System(system.to_string()), Message::User(user)]);
        for _ in 0..2 {
            match m.complete_for(PURPOSE_FIELD, &req).await {
                Ok(text) => {
                    if let Some(label) = parse_field(&text) {
                        return Some(label);
                    }
                }
                Err(e) => {
                    tracing::warn!("{PURPOSE_FIELD}: {e}");
                    return None;
                }
            }
        }
        None
    }

    async fn normalize_subfields(&self, m: &dyn ExtractModel) -> Result<()> {
        let existing = names_of(&self.store.fields().subfields()?);
        let mut counts: Vec<(String, usize)> = Vec::new();
        for (d, _) in &existing {
            if let Some(c) = counts.iter_mut().find(|(name, _)| name == d) {
                c.1 += 1;
            } else {
                counts.push((d.clone(), 1));
            }
        }
        if !counts.iter().any(|(_, n)| *n >= 2) {
            return Ok(());
        }
        let req = ChatRequest::new(vec![Message::System(NORM_SYSTEM.to_string()), Message::User(normalize_user(&existing))]);
        let mut reply = None;
        for _ in 0..2 {
            match m.complete_for(PURPOSE_FIELD_NORM, &req).await {
                Ok(text) => {
                    if first_object(&text).is_some() {
                        reply = Some(text);
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!("{PURPOSE_FIELD_NORM}: {e}");
                    return Ok(());
                }
            }
        }
        let Some(text) = reply else { return Ok(()) };
        for merge in parse_subfield_merges(&text, &existing) {
            for from in &merge.from {
                if from != &merge.name {
                    self.store.fields().rename_subfield(&merge.discipline, from, &merge.name)?;
                }
            }
        }
        Ok(())
    }

    /// The same sub-field name under two disciplines (「神经肌肉接头」 under 生物学 and 医学)
    /// is one sub-field: it moves to the discipline that holds most of its papers.
    fn one_discipline_per_subfield(&self) -> Result<()> {
        for (sub, from, to) in subfield_moves(&self.store.fields().subfields()?) {
            self.store.fields().move_subfield(&sub, &from, &to)?;
        }
        Ok(())
    }

    /// The user's own discipline and sub-field for a work; later runs keep it.
    pub fn set_work_field(&self, work_id: i64, discipline: &str, subfield: &str) -> Result<()> {
        let d = canon_discipline(discipline).ok_or_else(|| crate::Error::Msg(format!("没有这个学科：{discipline}")))?;
        let sub = clean_subfield(subfield).unwrap_or_else(|| UNCLASSIFIED.to_string());
        self.store.fields().put_user(work_id, d, &sub)?;
        Ok(())
    }

    /// What the edit control offers: the disciplines, and the sub-fields in use under each.
    pub fn field_choices(&self) -> Result<Vec<(String, Vec<String>)>> {
        let subs = self.store.fields().subfields()?;
        Ok(DISCIPLINES
            .iter()
            .map(|d| (d.to_string(), subs.iter().filter(|s| s.discipline == *d && s.subfield != UNCLASSIFIED).map(|s| s.subfield.clone()).collect()))
            .collect())
    }

    /// Classifications for the sidebar tree. Works with no row are simply absent.
    pub fn work_fields(&self) -> Result<Vec<WorkField>> {
        Ok(self
            .store
            .fields()
            .all()?
            .into_iter()
            .map(|r| WorkField { work_id: r.work_id, discipline: r.discipline, subfield: r.subfield })
            .collect())
    }

    /// Only this stage (CLI `paperca classify-fields`).
    pub async fn run_fields(&self, on_progress: impl Fn(crate::Progress) + Send + Sync + 'static) -> Result<Report> {
        use std::sync::atomic::Ordering;
        if self.shared.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(crate::Error::Msg("a scan is already running".into()));
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let _guard = crate::pipeline::RunGuard(self.shared.clone());
        let rep = Reporter::new(self.shared.clone(), on_progress, || {});
        let mut r = Report::default();
        self.stage_fields(&RunOptions::default(), &rep, &mut r).await?;
        rep.progress(Stage::Done, 1, 1, None);
        Ok(r)
    }

    pub(crate) async fn stage_fields(&self, _opts: &RunOptions, rep: &Reporter, r: &mut Report) -> Result<()> {
        // No usable bulk model: skip, the same way paper cards do. A message here would flash
        // 「标注学科」 at the end of every scan.
        let Some(m) = self.fields_model() else {
            return Ok(());
        };
        let model = m.model_id().unwrap_or_default();
        let tasks = self.store.fields().queue(&model, FIELD_PROMPT_VERSION)?;
        let total = tasks.len();
        if total > 0 {
            rep.progress(Stage::Fields, 0, total, Some("学科".into()));
        }
        let known = Arc::new(Mutex::new(names_of(&self.store.fields().subfields()?)));
        let mut stream = futures::stream::iter(tasks)
            .map(|t| {
                let (lib, m, known) = (self.clone(), m.clone(), known.clone());
                async move {
                    if lib.cancelled() {
                        return (t.work_id, None);
                    }
                    let existing = known.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let system = field_system(&existing);
                    let user = lib.work_text(&t);
                    let label = lib.complete_field(m.as_ref(), &system, user).await.map(|label| {
                        let subfield = reuse_subfield(&label.discipline, &label.subfield, &existing);
                        (label.discipline, subfield)
                    });
                    (t.work_id, label)
                }
            })
            .buffer_unordered(FIELD_CONCURRENCY);
        let mut done = 0;
        while let Some((work_id, label)) = stream.next().await {
            done += 1;
            if !self.cancelled() {
                rep.progress(Stage::Fields, done, total, Some("学科".into()));
            }
            if let Some((discipline, subfield)) = label {
                self.store.fields().put(work_id, &model, FIELD_PROMPT_VERSION, &discipline, &subfield)?;
                r.fields_labeled += 1;
                let mut g = known.lock().unwrap_or_else(|e| e.into_inner());
                if !g.iter().any(|(d, s)| d == &discipline && s == &subfield) {
                    g.push((discipline, subfield));
                }
            }
            if self.cancelled() {
                break;
            }
        }
        drop(stream);
        if !self.cancelled() {
            self.normalize_subfields(m.as_ref()).await?;
            self.one_discipline_per_subfield()?;
        }
        if r.fields_labeled > 0 {
            rep.changed();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::ExtractModel;
    use crate::pipeline::{Report, Reporter, RunOptions};
    use crate::Library;
    use futures::future::BoxFuture;
    use paperca_llm::{ChatRequest, Message};
    use paperca_store::{Store, WorkMeta};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_subfield_name_ends_up_under_one_discipline() {
        let row = |d: &str, s: &str, n: i64| SubfieldCount { discipline: d.into(), subfield: s.into(), works: n };
        let rows = vec![row("生物学", "神经肌肉接头", 6), row("医学", "神经肌肉接头", 5), row("生物学", "结构生物学", 40), row("医学", UNCLASSIFIED, 2), row("生物学", UNCLASSIFIED, 1)];
        assert_eq!(subfield_moves(&rows), vec![("神经肌肉接头".to_string(), "医学".to_string(), "生物学".to_string())]);
    }

    #[test]
    fn prompt_lists_every_discipline_and_the_names_to_reuse() {
        let empty = field_system(&[]);
        assert!(empty.contains("还没有子领域"));
        for d in DISCIPLINES {
            assert!(empty.contains(d), "{d}");
        }
        let full = field_system(&[("生物学".into(), "结构生物学".into()), ("计算机科学".into(), "机器学习".into())]);
        assert!(full.contains("结构生物学"));
        assert!(full.contains("机器学习"));
        assert!(full.contains("原样复用"));
        assert!(full.contains("原样照抄"));
        let user = field_user("AlphaFold", Some(2021), Some("Nature"), Some("protein structure"), None);
        assert!(user.contains("标题：AlphaFold"));
        assert!(user.contains("期刊：Nature"));
        assert!(!user.contains("正文开头"));
    }

    #[test]
    fn parse_accepts_only_a_listed_discipline_and_a_chinese_subfield() {
        let ok = parse_field("好的 {\"discipline\": \"生物学\", \"subfield\": \"结构生物学\"}").unwrap();
        assert_eq!(ok, FieldLabel { discipline: "生物学".into(), subfield: "结构生物学".into() });
        let fenced = parse_field("```json\n{\"discipline\": \"计算机科学\", \"subfield\": \"机器学习\"}\n```").unwrap();
        assert_eq!(fenced.subfield, "机器学习");
        let spaced = parse_field("{\"discipline\": \" 生物学 \", \"subfield\": \" 结构  生物学 \"}").unwrap();
        assert_eq!(spaced.discipline, "生物学");
        assert_eq!(spaced.subfield, "结构 生物学");
        assert!(parse_field("{\"discipline\": \"炼金术\", \"subfield\": \"点金术\"}").is_none());
        assert!(parse_field("{\"discipline\": \"生物学研究\", \"subfield\": \"结构生物学\"}").is_none());
        assert!(parse_field("{\"discipline\": \"生物学\", \"subfield\": \"x\"}").is_none());
        assert!(parse_field("{\"discipline\": \"生物学\", \"subfield\": \"cryo-EM\"}").is_none());
        assert!(parse_field("{\"discipline\": \"生物学\", \"subfield\": \"未分类\"}").is_none());
        assert!(parse_field("{\"discipline\": \"生物学\", \"subfield\": \"生物学\"}").is_none());
        assert!(parse_field("no json").is_none());
    }

    #[test]
    fn reuse_is_exact_and_merges_stay_inside_known_names() {
        let existing = vec![
            ("生物学".into(), "结构生物学".into()),
            ("生物学".into(), "结构生物".into()),
            ("计算机科学".into(), "机器学习".into()),
        ];
        assert_eq!(reuse_subfield("生物学", " 结构生物学 ", &existing), "结构生物学");
        assert_eq!(reuse_subfield("生物学", "结构生物", &existing), "结构生物");
        assert_eq!(reuse_subfield("计算机科学", "结构生物学", &existing), "结构生物学");
        let reply = r#"{"merges": [
            {"discipline": "生物学", "from": ["结构生物", "结构生物学"], "name": "结构生物学"},
            {"discipline": "生物学", "from": ["机器学习", "结构生物学"], "name": "结构生物学"},
            {"discipline": "炼金术", "from": ["结构生物", "结构生物学"], "name": "结构生物学"},
            {"discipline": "计算机科学", "from": ["机器学习"], "name": "机器学习"},
            {"discipline": "生物学", "from": ["结构生物学", "结构生物"], "name": "全新名字"}
        ]}"#;
        let m = parse_subfield_merges(reply, &existing);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].discipline, "生物学");
        assert_eq!(m[0].name, "结构生物学");
        assert_eq!(m[0].from.len(), 2);
    }

    struct Call {
        purpose: &'static str,
        system: String,
        user: String,
    }

    struct Fake {
        calls: Mutex<Vec<Call>>,
        n: AtomicUsize,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Fake { calls: Mutex::new(Vec::new()), n: AtomicUsize::new(0) })
        }
    }

    impl ExtractModel for Fake {
        fn model_id(&self) -> Option<String> {
            Some("test/fake".into())
        }
        fn complete<'a>(&'a self, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
            self.complete_for(PURPOSE_FIELD, req)
        }
        fn complete_for<'a>(&'a self, purpose: &'static str, req: &'a ChatRequest) -> BoxFuture<'a, std::result::Result<String, String>> {
            Box::pin(async move {
                self.n.fetch_add(1, Ordering::SeqCst);
                let system = req
                    .messages
                    .iter()
                    .find_map(|m| match m {
                        Message::System(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let user = req
                    .messages
                    .iter()
                    .find_map(|m| match m {
                        Message::User(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                assert_eq!(req.messages.len(), 2, "system + user, no sampling extras on the request");
                self.calls.lock().unwrap().push(Call { purpose, system: system.clone(), user: user.clone() });
                if purpose == PURPOSE_FIELD_NORM {
                    return Ok(
                        r#"{"merges":[{"discipline":"生物学","from":["结构生物","结构生物学"],"name":"结构生物学"}]}"#.into(),
                    );
                }
                if user.contains("AlphaFold") {
                    return Ok(r#"{"discipline":"生物学","subfield":"蛋白质结构预测"}"#.into());
                }
                if user.contains("second protein") {
                    if system.contains("蛋白质结构预测") {
                        return Ok(r#"{"discipline":"生物学","subfield":"蛋白质结构预测"}"#.into());
                    }
                    return Ok(r#"{"discipline":"生物学","subfield":"蛋白结构预测"}"#.into());
                }
                if user.contains("Alchemy") {
                    return Ok(r#"{"discipline":"炼金术","subfield":"点金术"}"#.into());
                }
                Ok(r#"{"discipline":"其他","subfield":"其他学科"}"#.into())
            })
        }
    }

    fn work(store: &Store, title: &str) -> i64 {
        store
            .works()
            .upsert_resolved(
                &WorkMeta {
                    title: Some(title.into()),
                    year: Some(2021),
                    venue: Some("Nature".into()),
                    abstract_text: Some(format!("{title}. A long enough abstract that the stage does not open a PDF.")),
                    ..Default::default()
                },
                &[],
            )
            .unwrap()
    }

    async fn run(lib: &Library) -> Report {
        let rep = Reporter::new(lib.shared.clone(), |_| {}, || {});
        let mut r = Report::default();
        lib.stage_fields(&RunOptions::default(), &rep, &mut r).await.unwrap();
        r
    }

    #[tokio::test]
    async fn stage_stores_model_choices_and_reuses_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let lib = Library::new(store, dir.path().into());
        let skipped = run(&lib).await;
        assert_eq!(skipped.fields_labeled, 0);

        let fake = Fake::new();
        lib.set_extract_model(fake.clone());
        let a = work(lib.store(), "AlphaFold protein folding");
        let c = work(lib.store(), "Alchemy of metals");
        let d = work(lib.store(), "A structure paper");
        let e = work(lib.store(), "Another structure paper");
        lib.store().fields().put(d, "test/fake", FIELD_PROMPT_VERSION, "生物学", "结构生物学").unwrap();
        lib.store().fields().put(e, "test/fake", FIELD_PROMPT_VERSION, "生物学", "结构生物").unwrap();

        let first = run(&lib).await;
        assert_eq!(first.fields_labeled, 1);
        let rows = lib.work_fields().unwrap();
        assert_eq!(rows.iter().find(|r| r.work_id == a).map(|r| r.subfield.as_str()), Some("蛋白质结构预测"));
        assert!(rows.iter().all(|r| r.work_id != c));
        assert!(rows.iter().filter(|r| r.work_id == d || r.work_id == e).all(|r| r.subfield == "结构生物学"));
        let calls = fake.calls.lock().unwrap();
        let alpha = calls.iter().find(|c| c.purpose == PURPOSE_FIELD && c.user.contains("AlphaFold")).unwrap();
        assert!(alpha.system.contains("计算机科学"));
        assert!(alpha.system.contains("结构生物学"));
        assert_eq!(calls.iter().filter(|c| c.purpose == PURPOSE_FIELD && c.user.contains("Alchemy")).count(), 2);
        assert_eq!(calls.iter().filter(|c| c.purpose == PURPOSE_FIELD_NORM).count(), 1);
        drop(calls);

        let before = fake.n.load(Ordering::SeqCst);
        let second = run(&lib).await;
        assert_eq!(second.fields_labeled, 0, "Alchemy is rejected again and not stored");
        let after_second = fake.calls.lock().unwrap();
        assert_eq!(
            after_second.iter().filter(|c| c.purpose == PURPOSE_FIELD && c.user.contains("AlphaFold")).count(),
            1,
            "a row at the current model and prompt version is not classified again"
        );
        assert!(
            after_second.iter().filter(|c| c.purpose == PURPOSE_FIELD && c.user.contains("Alchemy")).count() > 2,
            "a rejected reply is retried on the next run"
        );
        drop(after_second);
        assert!(fake.n.load(Ordering::SeqCst) > before, "two or more sub-fields still ask for a merge");

        let b = work(lib.store(), "A second protein structure paper");
        let third = run(&lib).await;
        assert_eq!(third.fields_labeled, 1);
        let again = fake.calls.lock().unwrap();
        let second_protein = again.iter().find(|c| c.user.contains("second protein")).unwrap();
        assert!(second_protein.system.contains("蛋白质结构预测"));
        assert_eq!(
            lib.work_fields().unwrap().iter().find(|r| r.work_id == b).map(|r| r.subfield.as_str()),
            Some("蛋白质结构预测")
        );
    }
}
