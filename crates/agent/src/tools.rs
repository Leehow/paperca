//! The agent's tools (DESIGN §10.2): read-only library access plus one UI action.
//! Each call yields text for the model and a short Chinese summary for the UI.

use crate::find::find_passages;
use crate::source::PaperSource;
use paperca_core::{WorkDetail, WorkSort, WorkSummary};
use paperca_llm::ToolDef;
use serde_json::{Value, json};
use std::sync::Arc;

/// Pages per `read_pages` call.
pub const MAX_READ_PAGES: u32 = 6;
/// Pages per `view_pages` call: each is a picture of up to ~1.5 MB.
pub const MAX_VIEW_PAGES: usize = 4;
/// Characters either side of a `find_in_paper` match.
const FIND_RADIUS: usize = 300;

/// The result of one tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub ok: bool,
    /// What the model sees (errors included, as text).
    pub content: String,
    /// Short Chinese line for the UI's `tool_end`.
    pub summary: String,
    /// `open_paper`: `(paper_id, page)` for the UI.
    pub open: Option<(i64, Option<u32>)>,
    /// `view_pages`: the pictures the model is to look at (the backend decides how they reach it).
    pub images: Vec<ToolImage>,
}

/// A picture a tool hands to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolImage {
    /// What it shows, e.g. `[paper:3] 第 5 页`.
    pub label: String,
    /// `image/png`.
    pub mime: String,
    pub data: Vec<u8>,
}

impl ToolOutcome {
    fn ok(content: String, summary: String) -> Self {
        ToolOutcome { ok: true, content, summary, open: None, images: Vec::new() }
    }
    fn err(message: String) -> Self {
        ToolOutcome { ok: false, content: format!("错误：{message}"), summary: message, open: None, images: Vec::new() }
    }
}

pub fn tool_defs() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, parameters: Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            "search_library",
            "在本地论文库里按关键词检索（标题、作者、摘要、全文；中英文都可以）。返回 paper_id、标题、作者、年份、期刊和匹配片段。找文献时可以换几种说法多查几次。",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "检索词，例如 subtomogram averaging 或 冷冻电镜"},
                    "year_from": {"type": "integer", "description": "只要这一年及以后的"},
                    "year_to": {"type": "integer", "description": "只要这一年及以前的"},
                    "limit": {"type": "integer", "description": "最多返回几篇，默认 10，最多 20"}
                },
                "required": ["query"]
            }),
        ),
        def(
            "semantic_search",
            "按意思检索论文库（语义向量，文字和页面图像都算）。适合描述性的找法，例如「讲组织样品高压冷冻的那篇」「有冷冻断层重构示意图的综述」。返回 paper_id、标题和最相关的页码；关键词检索找不到时也可以试它。库里还没有向量时返回空。",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "用一句话描述要找的内容"},
                    "limit": {"type": "integer", "description": "最多返回几篇，默认 8，最多 20"}
                },
                "required": ["query"]
            }),
        ),
        def(
            "list_papers",
            "按顺序浏览论文库（不检索）。sort：added 最近加入的在前，year 新的在前，title 按标题。",
            json!({
                "type": "object",
                "properties": {
                    "sort": {"type": "string", "enum": ["added", "year", "title"], "description": "排序方式，默认 added"},
                    "offset": {"type": "integer", "description": "跳过前几篇，默认 0"},
                    "limit": {"type": "integer", "description": "返回几篇，默认 20，最多 50"}
                }
            }),
        ),
        def(
            "get_paper",
            "看一篇论文的元数据：标题、作者、年份、期刊、DOI/arXiv、摘要和 PDF 页数。",
            json!({
                "type": "object",
                "properties": {"paper_id": {"type": "integer", "description": "论文编号"}},
                "required": ["paper_id"]
            }),
        ),
        def(
            "read_pages",
            "读一篇论文 PDF 的原文，从第 from 页到第 to 页（PDF 页码，从 1 开始；一次最多 6 页）。每页以「=== 第 n 页 ===」开头。",
            json!({
                "type": "object",
                "properties": {
                    "paper_id": {"type": "integer", "description": "论文编号"},
                    "from": {"type": "integer", "description": "起始页（含）"},
                    "to": {"type": "integer", "description": "结束页（含），省略时只读 from 这一页"}
                },
                "required": ["paper_id", "from"]
            }),
        ),
        def(
            "view_pages",
            "把一篇论文 PDF 的几页画成图片给你看（一次最多 4 页，PDF 页码从 1 开始）。read_pages 只给文字，图、曲线、显微照片、示意图、表格的版式和内容都看不到；用户问到图（Fig.）、图片、曲线、照片、表格、版面，或页面文字提到「Fig. 3 显示……」而你需要看到图本身时，用它。先用 find_in_paper / read_pages 定位到页码再看，不要整篇翻。图片会随这次调用一起交给你；当前模型不能看图时会返回错误，改用 read_pages。",
            json!({
                "type": "object",
                "properties": {
                    "paper_id": {"type": "integer", "description": "论文编号"},
                    "pages": {"type": "array", "items": {"type": "integer"}, "description": "要看的页码（PDF 页码，从 1 开始），最多 4 个，例如 [3, 4]"},
                    "sha": {"type": "string", "description": "可选：这篇有多个 PDF 文件时，指定看哪一个（get_paper 里列出的文件 sha，前 8 位以上即可）；省略时看主文件"}
                },
                "required": ["paper_id", "pages"]
            }),
        ),
        def(
            "find_in_paper",
            "在一篇论文的原文里按词查找段落，返回页码和前后各约 300 字。用来定位方法、结果、某个概念或公式出现的地方，再用 read_pages 细读。",
            json!({
                "type": "object",
                "properties": {
                    "paper_id": {"type": "integer", "description": "论文编号"},
                    "query": {"type": "string", "description": "要找的词或短语（原文用什么语言就用什么语言）"},
                    "limit": {"type": "integer", "description": "最多几段，默认 5，最多 8"}
                },
                "required": ["paper_id", "query"]
            }),
        ),
        def(
            "open_paper",
            "在界面上打开一篇论文（新标签页或切到已打开的标签页），可选跳到某一页。用户要「打开」「带我去看」时用。",
            json!({
                "type": "object",
                "properties": {
                    "paper_id": {"type": "integer", "description": "论文编号"},
                    "page": {"type": "integer", "description": "跳到第几页（PDF 页码，从 1 开始）"}
                },
                "required": ["paper_id"]
            }),
        ),
        def(
            "search_online",
            "上网检索学术文献（不是本地论文库）：同时查 Semantic Scholar、OpenAlex、PubMed、IEEE Xplore 和 ScienceDirect，按 DOI 合并。每篇给出标题、作者、年份、期刊、DOI、被引次数，以及下载地址：开放获取的 PDF 直接可下，其余是出版方页面（要用户有订阅）。库里已有的会标出 paper_id。用户想找库里没有的论文、找某方向的新文献、要下载地址时用它。检索词用英文效果最好。",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "检索词，英文为主，例如 cryo-electron tomography lamella"},
                    "year_from": {"type": "integer", "description": "只要这一年及以后的"},
                    "year_to": {"type": "integer", "description": "只要这一年及以前的"},
                    "limit": {"type": "integer", "description": "最多返回几篇，默认 10，最多 20"}
                },
                "required": ["query"]
            }),
        ),
        def(
            "read_web_page",
            "读用户此刻在内置浏览器里打开的网页或在线 PDF（还没加入论文库的也行）。PDF 按页给，普通网页按段落分成若干「页」。界面上下文里有 web_page 时用它。",
            json!({
                "type": "object",
                "properties": {
                    "from": {"type": "integer", "description": "从第几页读起，默认 1"},
                    "to": {"type": "integer", "description": "读到第几页（含），一次最多 6 页"}
                }
            }),
        ),
    ]
}

/// Run one tool call. Never fails: errors come back as a not-ok outcome whose text goes
/// to the model. Library access runs on the blocking pool.
pub async fn run_tool(src: Arc<dyn PaperSource>, name: &str, args: &Value) -> ToolOutcome {
    let (name, args) = (name.to_string(), args.clone());
    match tokio::task::spawn_blocking(move || dispatch(src.as_ref(), &name, &args)).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("工具运行失败：{e}")),
    }
}

type R<T> = Result<T, String>;

fn dispatch(src: &dyn PaperSource, name: &str, args: &Value) -> R<ToolOutcome> {
    match name {
        "search_library" => search_library(src, args),
        "semantic_search" => semantic_search(src, args),
        "list_papers" => list_papers(src, args),
        "get_paper" => get_paper(src, args),
        "read_pages" => read_pages(src, args),
        "find_in_paper" => find_in_paper(src, args),
        "view_pages" => view_pages(src, args),
        "open_paper" => open_paper(src, args),
        "read_web_page" => read_web_page(src, args),
        "search_online" => search_online(src, args),
        other => Err(format!("没有这个工具：{other}")),
    }
}

// ---------------------------------------------------------------------------- arguments

fn int(args: &Value, key: &str) -> R<Option<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .map(Some)
            .ok_or_else(|| format!("参数 {key} 应为整数")),
        Some(Value::String(s)) => s.trim().parse().map(Some).map_err(|_| format!("参数 {key} 应为整数")),
        Some(_) => Err(format!("参数 {key} 应为整数")),
    }
}

fn req_int(args: &Value, key: &str) -> R<i64> {
    int(args, key)?.ok_or_else(|| format!("缺少参数 {key}"))
}

fn page_arg(args: &Value, key: &str) -> R<Option<u32>> {
    match int(args, key)? {
        None => Ok(None),
        Some(n) if n >= 1 && n <= u32::MAX as i64 => Ok(Some(n as u32)),
        Some(n) => Err(format!("页码从 1 开始，{key}={n} 不对")),
    }
}

/// The pages asked for by `view_pages`: a list of integers (a lone number or "3, 5" is
/// accepted too), in the order given, without repeats; at most [`MAX_VIEW_PAGES`].
fn view_page_list(args: &Value) -> R<Vec<u32>> {
    let one = |v: &Value| -> R<u32> {
        let n = match v {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        match n {
            Some(n) if n >= 1 && n <= u32::MAX as i64 => Ok(n as u32),
            Some(n) => Err(format!("页码从 1 开始，{n} 不对")),
            None => Err("参数 pages 应为页码（整数）的列表".into()),
        }
    };
    let raw: Vec<Value> = match args.get("pages") {
        None | Some(Value::Null) => return Err("缺少参数 pages".into()),
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => s.split([',', '，', ' ']).filter(|p| !p.trim().is_empty()).map(|p| Value::String(p.into())).collect(),
        Some(v) => vec![v.clone()],
    };
    let mut pages: Vec<u32> = Vec::new();
    for v in &raw {
        let n = one(v)?;
        if !pages.contains(&n) {
            pages.push(n);
        }
    }
    if pages.is_empty() {
        return Err("pages 是空的，至少给一个页码".into());
    }
    if pages.len() > MAX_VIEW_PAGES {
        return Err(format!("一次最多看 {MAX_VIEW_PAGES} 页，这次给了 {} 页；先看最要紧的几页，需要再分次调用", pages.len()));
    }
    Ok(pages)
}

fn text(args: &Value, key: &str) -> R<Option<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
        Some(_) => Err(format!("参数 {key} 应为字符串")),
    }
}

fn limit(args: &Value, default: i64, max: i64) -> R<i64> {
    Ok(int(args, "limit")?.unwrap_or(default).clamp(1, max))
}

// ---------------------------------------------------------------------------- formatting

fn short_title(t: &str) -> String {
    const MAX: usize = 24;
    if t.chars().count() > MAX {
        format!("{}…", t.chars().take(MAX).collect::<String>())
    } else {
        t.to_string()
    }
}

/// `[paper:ID] Title — Author 等 (Year) · Venue`
fn paper_line(w: &WorkSummary) -> String {
    let mut s = format!("[paper:{}] {}", w.id, w.title);
    if let Some(a) = &w.first_author {
        s.push_str(" — ");
        s.push_str(a);
        if w.author_count > 1 {
            s.push_str(" 等");
        }
    }
    if let Some(y) = w.year {
        s.push_str(&format!(" ({y})"));
    }
    if let Some(v) = w.venue.as_deref().filter(|v| !v.trim().is_empty()) {
        s.push_str(" · ");
        s.push_str(v);
    }
    s
}

/// Index snippets are HTML (`<mark>` highlights, escaped entities); give the model plain text.
fn plain_snippet(s: &str) -> String {
    let s = s
        .replace("<mark>", "")
        .replace("</mark>", "")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn page_range(from: u32, to: u32) -> String {
    if from == to { format!("第 {from} 页") } else { format!("第 {from}–{to} 页") }
}

fn get_work(src: &dyn PaperSource, id: i64) -> R<WorkDetail> {
    src.get(id).map_err(|_| format!("找不到 paper_id={id} 的论文"))
}

fn has_text(pages: &[(u32, String)]) -> bool {
    pages.iter().any(|(_, t)| !t.trim().is_empty())
}

/// Scans are OCR'd by the pipeline (DESIGN §7.3), so blank pages here mean OCR read nothing.
const NO_TEXT: &str = "这篇没有文字层";

/// Page text of a work, or a not-ok outcome explaining why there is none.
fn text_pages(src: &dyn PaperSource, id: i64) -> R<Result<Vec<(u32, String)>, ToolOutcome>> {
    get_work(src, id)?;
    let pages = src.pages(id).map_err(|e| format!("读不到这篇的原文：{e}"))?;
    if !has_text(&pages) {
        return Ok(Err(ToolOutcome::ok(
            format!("{NO_TEXT}，本机文字识别（OCR）也没读出内容（可能是图片或扫描太模糊），读不到原文。可以用 get_paper 看摘要和元数据。"),
            NO_TEXT.into(),
        )));
    }
    Ok(Ok(pages))
}

// ---------------------------------------------------------------------------- tools

fn search_library(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let query = text(args, "query")?.ok_or("缺少参数 query")?;
    let (from, to) = (int(args, "year_from")?, int(args, "year_to")?);
    let res = src
        .search(&query, from.map(|y| y as i32), to.map(|y| y as i32), limit(args, 10, 20)?)
        .map_err(|e| format!("检索失败：{e}"))?;
    if res.items.is_empty() {
        return Ok(ToolOutcome::ok(format!("没有找到与「{query}」匹配的论文。"), "没有找到".into()));
    }
    let mut out = format!("共 {} 篇匹配，显示 {} 篇：\n", res.total, res.items.len());
    for h in &res.items {
        out.push_str(&paper_line(&h.work));
        out.push('\n');
        if let Some(s) = h.body_snippet.as_deref().map(plain_snippet).filter(|s| !s.is_empty()) {
            out.push_str(&format!("  片段：{s}\n"));
        }
    }
    Ok(ToolOutcome::ok(out, format!("找到 {} 篇", res.total)))
}

fn semantic_search(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let query = text(args, "query")?.ok_or("缺少参数 query")?;
    let hits = src.semantic(&query, limit(args, 8, 20)? as usize).map_err(|e| format!("语义检索失败：{e}"))?;
    if hits.is_empty() {
        return Ok(ToolOutcome::ok("没有找到（或论文库还没有语义向量）。".into(), "没有找到".into()));
    }
    let mut out = format!("按意思最接近的 {} 篇：\n", hits.len());
    for (w, page) in &hits {
        out.push_str(&paper_line(w));
        if let Some(p) = page {
            out.push_str(&format!("  最相关：第 {p} 页"));
        }
        out.push('\n');
    }
    Ok(ToolOutcome::ok(out, format!("找到 {} 篇", hits.len())))
}

fn list_papers(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let sort = match text(args, "sort")?.as_deref() {
        None | Some("added") => WorkSort::AddedDesc,
        Some("year") => WorkSort::YearDesc,
        Some("title") => WorkSort::TitleAsc,
        Some(o) => return Err(format!("sort 只能是 added、year 或 title，不是 {o}")),
    };
    let offset = int(args, "offset")?.unwrap_or(0).max(0);
    let page = src.list(sort, offset, limit(args, 20, 50)?).map_err(|e| format!("列出论文失败：{e}"))?;
    if page.items.is_empty() {
        return Ok(ToolOutcome::ok(format!("论文库共 {} 篇，这个范围里没有。", page.total), "没有更多了".into()));
    }
    let mut out = format!(
        "论文库共 {} 篇，这是第 {}–{} 篇：\n",
        page.total,
        offset + 1,
        offset + page.items.len() as i64
    );
    for w in &page.items {
        out.push_str(&paper_line(w));
        out.push('\n');
    }
    Ok(ToolOutcome::ok(out, format!("列出 {} 篇（共 {}）", page.items.len(), page.total)))
}

fn get_paper(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let id = req_int(args, "paper_id")?;
    let d = get_work(src, id)?;
    let w = &d.summary;
    let mut out = format!("[paper:{}] {}\n", w.id, w.title);
    if !d.authors.is_empty() {
        let names: Vec<&str> = d.authors.iter().take(30).map(|a| a.display.as_str()).collect();
        out.push_str(&format!("作者：{}", names.join(", ")));
        if d.authors.len() > 30 {
            out.push_str(&format!(" 等（共 {} 位）", d.authors.len()));
        }
        out.push('\n');
    }
    if let Some(y) = w.year {
        out.push_str(&format!("年份：{y}\n"));
    }
    if let Some(v) = &w.venue {
        let mut line = format!("期刊/会议：{v}");
        for (label, val) in [("卷", &d.volume), ("期", &d.issue), ("页", &d.pages)] {
            if let Some(val) = val {
                line.push_str(&format!("，{label} {val}"));
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
    for (label, val) in [("DOI", &w.doi), ("arXiv", &d.arxiv_id), ("PMID", &d.pmid)] {
        if let Some(val) = val {
            out.push_str(&format!("{label}：{val}\n"));
        }
    }
    if let Some(doi) = &d.published_version_doi {
        out.push_str(&format!("正式发表版本 DOI：{doi}\n"));
    }
    if let Some(c) = d.cited_by_count {
        out.push_str(&format!("被引次数：{c}\n"));
    }
    let pages_note = match src.pages(id) {
        Ok(p) if !has_text(&p) => format!("PDF 共 {} 页，{NO_TEXT}，OCR 也没读出内容（读不到原文）", p.len()),
        Ok(p) => format!("PDF 共 {} 页", p.len()),
        Err(_) => "PDF 页数未知（本地文件读不到）".into(),
    };
    out.push_str(&pages_note);
    out.push('\n');
    let mut shas: Vec<&str> = d.files.iter().filter(|f| f.present).map(|f| f.sha256.as_str()).collect();
    shas.dedup();
    if shas.len() > 1 {
        let short: Vec<&str> = shas.iter().map(|s| &s[..s.len().min(12)]).collect();
        out.push_str(&format!("有 {} 个不同的 PDF 文件（view_pages 的 sha 参数可选）：{}\n", shas.len(), short.join("、")));
    }
    match d.abstract_text.as_deref().filter(|a| !a.trim().is_empty()) {
        Some(a) => out.push_str(&format!("摘要：{}\n", a.trim())),
        None => out.push_str("摘要：（没有）\n"),
    }
    Ok(ToolOutcome::ok(out, format!("《{}》", short_title(&w.title))))
}

fn read_pages(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let id = req_int(args, "paper_id")?;
    let from = page_arg(args, "from")?.ok_or("缺少参数 from")?;
    let to = page_arg(args, "to")?.unwrap_or(from);
    if to < from {
        return Err(format!("to（{to}）不能小于 from（{from}）"));
    }
    let pages = match text_pages(src, id)? {
        Ok(p) => p,
        Err(o) => return Ok(o),
    };
    let count = pages.iter().map(|p| p.0).max().unwrap_or(0);
    if from > count {
        return Err(format!("这篇只有 {count} 页"));
    }
    let mut note = String::new();
    let mut end = to.min(count);
    if end - from + 1 > MAX_READ_PAGES {
        end = from + MAX_READ_PAGES - 1;
        note = format!("（一次最多读 {MAX_READ_PAGES} 页，这次只给了{}）\n", page_range(from, end));
    }
    let mut out = note;
    for n in from..=end {
        out.push_str(&format!("=== 第 {n} 页 ===\n"));
        match pages.iter().find(|p| p.0 == n).map(|p| p.1.trim()).filter(|t| !t.is_empty()) {
            Some(t) => out.push_str(t),
            None => out.push_str("（这一页没有文字）"),
        }
        out.push('\n');
    }
    if end < to && to > count {
        out.push_str(&format!("（这篇只有 {count} 页）\n"));
    }
    Ok(ToolOutcome::ok(out, format!("读了{}", page_range(from, end))))
}

fn search_online(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let query = text(args, "query")?.ok_or("缺少参数 query")?;
    let year = |k: &str| int(args, k).map(|y| y.map(|y| y as i32));
    let q = paperca_core::online::LitQuery { query: query.clone(), limit: limit(args, 10, 20)? as usize, year_from: year("year_from")?, year_to: year("year_to")? };
    let r = src.search_online(&q).map_err(|e| format!("上网检索失败：{e}"))?;
    let per: Vec<String> = r.counts.iter().map(|(s, n)| format!("{s} {n}")).collect();
    let mut out = format!("上网检索「{query}」，合并后 {} 篇（{}）\n", r.hits.len(), per.join("、"));
    for (s, e) in &r.errors {
        out.push_str(&format!("（{s} 这次没查到：{e}）\n"));
    }
    for (i, h) in r.hits.iter().enumerate() {
        let w = &h.hit;
        let mut authors = w.authors.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        if w.authors.len() > 3 {
            authors.push_str(" 等");
        }
        out.push_str(&format!("\n{}. {}", i + 1, w.title));
        if !authors.is_empty() {
            out.push_str(&format!(" — {authors}"));
        }
        if let Some(y) = w.year {
            out.push_str(&format!(" ({y})"));
        }
        if let Some(v) = &w.venue {
            out.push_str(&format!(" · {v}"));
        }
        out.push('\n');
        if let Some(d) = &w.doi {
            out.push_str(&format!("   DOI {d}"));
        }
        if let Some(c) = w.cited_by {
            out.push_str(&format!("  被引 {c}"));
        }
        out.push_str(&format!("  来源：{}\n", w.sources.join("、")));
        if let Some(id) = h.in_library {
            out.push_str(&format!("   论文库里已有：[paper:{id}]\n"));
        }
        for l in &w.links {
            let what = match (l.kind, l.open) {
                ("pdf", true) => "PDF（开放获取）",
                ("pdf", false) => "PDF（需订阅）",
                (_, true) => "页面（开放获取）",
                _ => "页面",
            };
            out.push_str(&format!("   {what} {}：{}\n", l.via, l.url));
        }
    }
    Ok(ToolOutcome::ok(out, format!("网上找到 {} 篇", r.hits.len())))
}

fn read_web_page(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let Some((url, title, pages)) = src.web_page()? else {
        return Ok(ToolOutcome::ok("浏览器里现在没有打开的网页。".into(), "没有打开的网页".into()));
    };
    let count = pages.iter().map(|p| p.0).max().unwrap_or(0);
    let mut out = format!("网页：{title}\n地址：{url}\n共 {count} 页\n");
    if count == 0 {
        out.push_str("（还没读到这一页的文字：可能还在载入，或者页面没有文字）");
        return Ok(ToolOutcome::ok(out, "网页还没有文字".into()));
    }
    let from = page_arg(args, "from")?.unwrap_or(1).min(count);
    let to = page_arg(args, "to")?.unwrap_or(from).clamp(from, count).min(from + MAX_READ_PAGES - 1);
    for n in from..=to {
        out.push_str(&format!("=== 第 {n} 页 ===\n"));
        match pages.iter().find(|p| p.0 == n).map(|p| p.1.trim()).filter(|t| !t.is_empty()) {
            Some(t) => out.push_str(t),
            None => out.push_str("（这一页没有文字）"),
        }
        out.push('\n');
    }
    Ok(ToolOutcome::ok(out, format!("读了网页{}", page_range(from, to))))
}

fn find_in_paper(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let id = req_int(args, "paper_id")?;
    let query = text(args, "query")?.ok_or("缺少参数 query")?;
    let lim = limit(args, 5, 8)? as usize;
    let pages = match text_pages(src, id)? {
        Ok(p) => p,
        Err(o) => return Ok(o),
    };
    let found = find_passages(&pages, &query, lim, FIND_RADIUS);
    if found.passages.is_empty() {
        return Ok(ToolOutcome::ok(
            format!("这篇论文的原文里没有找到「{query}」。可以换个说法（比如英文原词）再找。"),
            format!("没有找到「{}」", short_title(&query)),
        ));
    }
    let mut out = format!("「{query}」共匹配 {} 处，最相关的 {} 段：\n", found.matches, found.passages.len());
    for p in &found.passages {
        out.push_str(&format!("--- 第 {} 页 ---\n{}\n", p.page, p.text));
    }
    let pages_hit: Vec<String> = {
        let mut v: Vec<u32> = found.passages.iter().map(|p| p.page).collect();
        v.dedup();
        v.iter().map(|n| n.to_string()).collect()
    };
    Ok(ToolOutcome::ok(
        out,
        format!("找到 {} 段（第 {} 页）", found.passages.len(), pages_hit.join("、")),
    ))
}

fn view_pages(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let id = req_int(args, "paper_id")?;
    let pages = view_page_list(args)?;
    let sha = text(args, "sha")?;
    if let Some(s) = &sha
        && !(s.len() >= 8 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("参数 sha 应是文件哈希的十六进制前缀（至少 8 位）".into());
    }
    let d = get_work(src, id)?;
    if sha.is_none()
        && let Ok(all) = src.pages(id)
        && let Some(&bad) = pages.iter().find(|&&p| p as usize > all.len())
    {
        return Err(format!("这篇只有 {} 页，没有第 {bad} 页", all.len()));
    }
    let rendered = src.page_images(id, sha.as_deref(), &pages).map_err(|e| format!("画不出这些页：{e}"))?;
    let images: Vec<ToolImage> = rendered
        .into_iter()
        .map(|(n, data)| ToolImage { label: format!("[paper:{id}] 第 {n} 页"), mime: "image/png".into(), data })
        .collect();
    let list = pages.iter().map(u32::to_string).collect::<Vec<_>>().join("、");
    Ok(ToolOutcome {
        ok: true,
        content: format!("已把 [paper:{id}]《{}》第 {list} 页画成图片，依次附在后面，请看图作答。", d.summary.title),
        summary: format!("看了《{}》第 {list} 页", short_title(&d.summary.title)),
        open: None,
        images,
    })
}

fn open_paper(src: &dyn PaperSource, args: &Value) -> R<ToolOutcome> {
    let id = req_int(args, "paper_id")?;
    let page = page_arg(args, "page")?;
    let d = get_work(src, id)?;
    let title = short_title(&d.summary.title);
    let at = page.map(|p| format!("第 {p} 页")).unwrap_or_default();
    Ok(ToolOutcome {
        ok: true,
        content: format!("已在界面上打开 [paper:{id}]《{}》{at}。", d.summary.title),
        summary: format!("打开《{title}》{at}"),
        open: Some((id, page)),
        images: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeLibrary;

    async fn call(name: &str, args: Value) -> ToolOutcome {
        run_tool(Arc::new(FakeLibrary::sample()), name, &args).await
    }

    #[test]
    fn defs_are_object_schemas() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["search_library", "semantic_search", "list_papers", "get_paper", "read_pages", "view_pages", "find_in_paper", "open_paper", "search_online", "read_web_page"]);
        for d in &defs {
            assert_eq!(d.parameters["type"], "object", "{}", d.name);
            for r in d.parameters["required"].as_array().into_iter().flatten() {
                assert!(d.parameters["properties"].get(r.as_str().unwrap()).is_some());
            }
        }
    }

    #[tokio::test]
    async fn search_lists_hits_without_markup() {
        let o = call("search_library", json!({"query": "cryo", "limit": 50})).await;
        assert!(o.ok);
        assert_eq!(o.summary, "找到 2 篇");
        assert!(o.content.contains("[paper:1] Cryo-EM of ribosomes — Ada Lovelace 等 (2021) · Nature"));
        assert!(o.content.contains("片段：cryo & EM"));
        assert!(!o.content.contains("<mark>"));
        let none = call("search_library", json!({"query": "zzz"})).await;
        assert_eq!(none.summary, "没有找到");
        let bad = call("search_library", json!({})).await;
        assert!(!bad.ok && bad.content.starts_with("错误："));
    }

    #[tokio::test]
    async fn list_and_get() {
        let o = call("list_papers", json!({"sort": "year", "limit": 1})).await;
        assert!(o.ok);
        assert!(o.content.contains("共 3 篇，这是第 1–1 篇"));
        assert_eq!(o.summary, "列出 1 篇（共 3）");
        assert!(!call("list_papers", json!({"sort": "random"})).await.ok);

        let g = call("get_paper", json!({"paper_id": "1"})).await;
        assert!(g.ok);
        assert!(g.content.contains("DOI：10.1/cryo"));
        assert!(g.content.contains("PDF 共 8 页"));
        assert!(g.content.contains("摘要：We image ribosomes."));
        assert_eq!(g.summary, "《Cryo-EM of ribosomes》");
        let scan = call("get_paper", json!({"paper_id": 3})).await;
        assert!(scan.content.contains("没有文字层"));
        let missing = call("get_paper", json!({"paper_id": 99})).await;
        assert!(!missing.ok);
        assert_eq!(missing.summary, "找不到 paper_id=99 的论文");
    }

    #[tokio::test]
    async fn read_pages_ranges_and_limits() {
        let o = call("read_pages", json!({"paper_id": 1, "from": 3, "to": 5})).await;
        assert!(o.ok);
        assert_eq!(o.summary, "读了第 3–5 页");
        assert!(o.content.contains("=== 第 3 页 ===\nPage three text"));
        assert!(o.content.contains("=== 第 5 页 ==="));
        assert!(!o.content.contains("=== 第 6 页 ==="));

        let one = call("read_pages", json!({"paper_id": 1, "from": 2})).await;
        assert_eq!(one.summary, "读了第 2 页");

        let capped = call("read_pages", json!({"paper_id": 1, "from": 1, "to": 8})).await;
        assert_eq!(capped.summary, "读了第 1–6 页");
        assert!(capped.content.contains("一次最多读 6 页"));

        let tail = call("read_pages", json!({"paper_id": 1, "from": 7, "to": 20})).await;
        assert_eq!(tail.summary, "读了第 7–8 页");
        assert!(tail.content.contains("这篇只有 8 页"));

        let past = call("read_pages", json!({"paper_id": 1, "from": 9})).await;
        assert!(!past.ok);
        assert_eq!(past.summary, "这篇只有 8 页");
        assert!(!call("read_pages", json!({"paper_id": 1, "from": 0})).await.ok);
        assert!(!call("read_pages", json!({"paper_id": 1, "from": 4, "to": 2})).await.ok);

        let scan = call("read_pages", json!({"paper_id": 3, "from": 1})).await;
        assert!(scan.ok);
        assert_eq!(scan.summary, "这篇没有文字层");
        let unreadable = call("read_pages", json!({"paper_id": 2, "from": 1})).await;
        assert!(!unreadable.ok);
        assert!(unreadable.summary.starts_with("读不到这篇的原文"));
    }

    #[tokio::test]
    async fn find_returns_pages_and_snippets() {
        let o = call("find_in_paper", json!({"paper_id": 1, "query": "WEDGE", "limit": 20})).await;
        assert!(o.ok, "{o:?}");
        assert_eq!(o.summary, "找到 1 段（第 4 页）");
        assert!(o.content.contains("--- 第 4 页 ---\nPage four: missing wedge correction."));
        let none = call("find_in_paper", json!({"paper_id": 1, "query": "graphene"})).await;
        assert!(none.ok);
        assert_eq!(none.summary, "没有找到「graphene」");
        assert_eq!(call("find_in_paper", json!({"paper_id": 3, "query": "x"})).await.summary, "这篇没有文字层");
    }

    #[tokio::test]
    async fn open_paper_requests_the_ui() {
        let o = call("open_paper", json!({"paper_id": 1, "page": 4})).await;
        assert!(o.ok);
        assert_eq!(o.open, Some((1, Some(4))));
        assert_eq!(o.summary, "打开《Cryo-EM of ribosomes》第 4 页");
        let no_page = call("open_paper", json!({"paper_id": 1})).await;
        assert_eq!(no_page.open, Some((1, None)));
        let missing = call("open_paper", json!({"paper_id": 42})).await;
        assert!(!missing.ok && missing.open.is_none());
        assert!(!call("nope", json!({})).await.ok);
    }

    #[tokio::test]
    async fn view_pages_checks_its_arguments() {
        for (args, msg) in [
            (json!({"paper_id": 1}), "缺少参数 pages"),
            (json!({"paper_id": 1, "pages": []}), "至少给一个页码"),
            (json!({"paper_id": 1, "pages": [1, 2, 3, 4, 5]}), "一次最多看 4 页"),
            (json!({"paper_id": 1, "pages": [0]}), "页码从 1 开始"),
            (json!({"paper_id": 1, "pages": ["x"]}), "应为页码"),
            (json!({"paper_id": 1, "pages": [9]}), "这篇只有 8 页，没有第 9 页"),
            (json!({"paper_id": 1, "pages": [1], "sha": "zz"}), "参数 sha"),
            (json!({"pages": [1]}), "缺少参数 paper_id"),
            (json!({"paper_id": 77, "pages": [1]}), "找不到 paper_id=77"),
        ] {
            let o = call("view_pages", args.clone()).await;
            assert!(!o.ok && o.content.contains(msg) && o.images.is_empty(), "{args}: {}", o.content);
        }
    }

    #[tokio::test]
    async fn view_pages_hands_back_pictures_in_the_order_asked() {
        // A list, a lone number and "5, 3" are all fine; repeats are dropped.
        let o = call("view_pages", json!({"paper_id": 1, "pages": ["5", 3, 5]})).await;
        assert!(o.ok, "{}", o.content);
        assert_eq!(o.images.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["[paper:1] 第 5 页", "[paper:1] 第 3 页"]);
        assert!(o.images.iter().all(|i| i.mime == "image/png" && !i.data.is_empty()));
        assert!(o.content.contains("第 5、3 页") && o.content.contains("画成图片"));
        assert_eq!(o.summary, "看了《Cryo-EM of ribosomes》第 5、3 页");
        let o = call("view_pages", json!({"paper_id": 1, "pages": 2, "sha": "ABCDEF0123"})).await;
        assert!(o.ok && o.images.len() == 1);
        let o = call("view_pages", json!({"paper_id": 1, "pages": "1, 2"})).await;
        assert_eq!(o.images.len(), 2);
        assert!(tool_defs().iter().any(|d| d.name == "view_pages" && d.description.contains("Fig.")));
    }
}
