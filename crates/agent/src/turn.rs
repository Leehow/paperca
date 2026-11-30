//! The ReAct loop for one user message (DESIGN §10.1, §10.5).

use crate::images;
use crate::model::Model;
use crate::source::PaperSource;
use crate::tools::{ToolImage, run_tool, tool_defs};
use crate::wire::AgentEvent;
use crate::{MAX_STEPS, MAX_TOOL_RESULT_CHARS, MESSAGE_BUDGET_CHARS};
use paperca_llm::{ChatEvent, ChatRequest, ImageRef, Message, ToolCall};
use serde_json::Value;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where the loop's events go (the UI channel).
pub type Emit = Arc<dyn Fn(AgentEvent) + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnOutcome {
    /// Model calls made (the forced final answer counts).
    pub steps: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cancelled: bool,
}

/// Sent (without tools) when the step budget is used up; not kept in the history.
const FORCE_FINAL: &str = "（系统提示：工具调用的步数已经用完。请不要再调用工具，根据上面已经查到的信息直接回答用户；没查到的部分如实说明。）";
const OMITTED: &str = "（已省略较早的工具结果：";
const TRUNCATED: &str = "\n…（结果太长，后面已截断。可以缩小范围再查。）";

/// Starts the user messages the loop adds itself to hand page pictures to the model (a `tool`
/// message cannot carry pictures) and their replacements; the UI does not show them as
/// questions ([`is_page_view`]).
pub(crate) const PAGE_VIEW_MARK: &str = "【查看页面】";
const PAGE_VIEW_LEAD: &str = "【查看页面】view_pages 画出的页面图片，依次是：";
/// Page pictures kept in the history while a turn runs (the newest ones); the older ones
/// become a text note. At the start of the next turn all of them do.
const KEEP_VIEWED_IMAGES: usize = 8;

/// A message the loop added to show page pictures (or the note that replaced them).
pub(crate) fn is_page_view(m: &Message) -> bool {
    match m {
        Message::User(t) | Message::UserImages { text: t, .. } => t.starts_with(PAGE_VIEW_MARK),
        _ => false,
    }
}

/// Replace the page-picture messages by a text note, oldest first, until at most `keep`
/// pictures are left. The labels stay in the note, so the model knows what it looked at and
/// can call `view_pages` again.
pub(crate) fn prune_page_views(messages: &mut [Message], keep: usize) {
    let mut total: usize = messages.iter().map(|m| if let (true, Message::UserImages { images, .. }) = (is_page_view(m), m) { images.len() } else { 0 }).sum();
    for m in messages.iter_mut() {
        if total <= keep {
            break;
        }
        if let Message::UserImages { text, images } = m
            && text.starts_with(PAGE_VIEW_MARK)
        {
            total -= images.len();
            let what = text.strip_prefix(PAGE_VIEW_LEAD).unwrap_or(text).to_string();
            *m = Message::User(format!("{PAGE_VIEW_MARK}（较早看过的页面图片已省略：{what}。需要再看就重新调用 view_pages。）"));
        }
    }
}

/// What one tool call leaves for the history: the text, and pictures (label, file).
struct CallResult {
    content: String,
    shots: Vec<(String, ImageRef)>,
}

struct StepOut {
    text: String,
    calls: Vec<ToolCall>,
    reasoning: Option<Value>,
    stopped: bool,
}

async fn call_model(
    model: &dyn Model,
    req: &ChatRequest,
    cancel: &AtomicBool,
    emit: &Emit,
    out: &mut TurnOutcome,
) -> Result<StepOut, String> {
    let mut s = StepOut { text: String::new(), calls: Vec::new(), reasoning: None, stopped: false };
    let mut usage = (0u64, 0u64);
    let res = {
        let mut on_event = |ev: &ChatEvent| {
            if cancel.load(Ordering::SeqCst) {
                s.stopped = true;
                return ControlFlow::Break(());
            }
            match ev {
                ChatEvent::ReasoningDelta(t) => emit(AgentEvent::Reasoning { text: t.clone() }),
                ChatEvent::TextDelta(t) => {
                    s.text.push_str(t);
                    emit(AgentEvent::Text { text: t.clone() });
                }
                ChatEvent::ToolCall { id, name, args } => {
                    s.calls.push(ToolCall { id: id.clone(), name: name.clone(), args: args.clone() })
                }
                ChatEvent::Done { usage: u, raw_reasoning, .. } => {
                    usage = (u.prompt_tokens, u.completion_tokens);
                    s.reasoning = raw_reasoning.clone();
                }
            }
            ControlFlow::Continue(())
        };
        model.chat(req, &mut on_event).await
    };
    out.tokens_in += usage.0;
    out.tokens_out += usage.1;
    res?;
    Ok(s)
}

fn cap(mut content: String) -> String {
    if let Some((i, _)) = content.char_indices().nth(MAX_TOOL_RESULT_CHARS) {
        content.truncate(i);
        content.push_str(TRUNCATED);
    }
    content
}

fn message_chars(m: &Message) -> usize {
    match m {
        Message::System(s) | Message::User(s) => s.chars().count(),
        Message::UserImages { text, .. } => text.chars().count(),
        Message::Assistant { text, tool_calls, reasoning } => {
            text.as_deref().map_or(0, |t| t.chars().count())
                + tool_calls.iter().map(|c| c.name.len() + c.args.to_string().len()).sum::<usize>()
                + reasoning.as_ref().map_or(0, |r| match r {
                    Value::String(s) => s.chars().count(),
                    v => v.to_string().len(),
                })
        }
        Message::Tool { content, .. } => content.chars().count(),
    }
}

/// While the messages exceed the budget, replace the oldest tool results with a one-line
/// note of what the call was, so the model can repeat it if it needs the text again.
pub(crate) fn compact(messages: &mut [Message], budget: usize) {
    let mut total: usize = messages.iter().map(message_chars).sum();
    if total <= budget {
        return;
    }
    let calls: std::collections::HashMap<String, (String, String)> = messages
        .iter()
        .filter_map(|m| match m {
            Message::Assistant { tool_calls, .. } => Some(tool_calls),
            _ => None,
        })
        .flatten()
        .map(|c| (c.id.clone(), (c.name.clone(), c.args.to_string())))
        .collect();
    for m in messages.iter_mut() {
        if total <= budget {
            break;
        }
        if let Message::Tool { tool_call_id, content } = m {
            if content.starts_with(OMITTED) {
                continue;
            }
            let what = calls
                .get(tool_call_id)
                .map(|(n, a)| format!("{n} {a}"))
                .unwrap_or_else(|| tool_call_id.clone());
            let note = format!("{OMITTED}{what}。需要的话重新调用。）");
            total = total - content.chars().count() + note.chars().count();
            *content = note;
        }
    }
}

async fn run_calls(
    calls: &[ToolCall],
    src: &Arc<dyn PaperSource>,
    emit: &Emit,
    can_view: &Result<(), String>,
    images_dir: Option<&Path>,
) -> Vec<CallResult> {
    for c in calls {
        emit(AgentEvent::ToolStart { id: c.id.clone(), name: c.name.clone(), args: c.args.clone() });
    }
    let runs = calls.iter().map(|c| {
        let (src, emit) = (src.clone(), emit.clone());
        async move {
            if c.name == "view_pages"
                && let Err(why) = can_view
            {
                let message = format!("{why} 想看页面里的文字请用 read_pages。");
                emit(AgentEvent::ToolEnd { id: c.id.clone(), ok: false, summary: "当前模型不能看图".into() });
                return CallResult { content: format!("错误：{message}"), shots: Vec::new() };
            }
            let mut o = run_tool(src, &c.name, &c.args).await;
            if let Some((paper_id, page)) = o.open {
                emit(AgentEvent::OpenPaper { paper_id, page });
            }
            let mut shots = Vec::new();
            if !o.images.is_empty() {
                match store_shots(&o.images, images_dir) {
                    Ok(s) => shots = s,
                    Err(e) => {
                        o.ok = false;
                        o.summary = e.clone();
                        o.content = format!("错误：{e}");
                    }
                }
            }
            emit(AgentEvent::ToolEnd { id: c.id.clone(), ok: o.ok, summary: o.summary });
            CallResult { content: cap(o.content), shots }
        }
    });
    futures::future::join_all(runs).await
}

/// Keep the pictures as files in `dir`; they are read back when a request is built.
fn store_shots(pics: &[ToolImage], dir: Option<&Path>) -> Result<Vec<(String, ImageRef)>, String> {
    let dir = dir.ok_or("这里没有地方存图片，没法把页面图片交给模型")?;
    pics.iter()
        .map(|p| images::store_bytes(dir, &p.data).unwrap_or_else(|| Err("页面图片不是支持的格式".into())).map(|r| (p.label.clone(), r)))
        .collect()
}

fn assistant(text: String, tool_calls: Vec<ToolCall>, reasoning: Option<Value>) -> Message {
    let text = if text.is_empty() && !tool_calls.is_empty() { None } else { Some(text) };
    Message::Assistant { text, tool_calls, reasoning }
}

/// Run the loop on `messages` (system, history, and this turn's user message last) until
/// the model answers without tools, the step budget is used up (then one forced no-tools
/// answer), or `cancel` is set. Appends the turn's assistant and tool messages, including
/// each step's reasoning verbatim. Emits every event except `done` / `error`.
/// A cancelled step keeps its partial text and drops its unexecuted tool calls.
///
/// Pages the model looked at (`view_pages`) reach it as a user message with pictures after the
/// step's tool results, the pictures kept as files in `images_dir` (without one the tool
/// reports it cannot show them). Pictures from earlier turns are replaced by a text note
/// first, and within a turn only the newest few stay: they cost far more than text.
pub async fn run_turn(
    model: &dyn Model,
    src: Arc<dyn PaperSource>,
    messages: &mut Vec<Message>,
    cancel: &AtomicBool,
    emit: &Emit,
    images_dir: Option<&Path>,
) -> Result<TurnOutcome, String> {
    run_turn_with(model, src, messages, cancel, emit, MAX_STEPS, MESSAGE_BUDGET_CHARS, images_dir).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_turn_with(
    model: &dyn Model,
    src: Arc<dyn PaperSource>,
    messages: &mut Vec<Message>,
    cancel: &AtomicBool,
    emit: &Emit,
    max_steps: u32,
    budget: usize,
    images_dir: Option<&Path>,
) -> Result<TurnOutcome, String> {
    let defs = tool_defs();
    let can_view = model.image_input();
    prune_page_views(messages, 0);
    let mut out = TurnOutcome::default();
    for n in 1..=max_steps {
        if cancel.load(Ordering::SeqCst) {
            out.cancelled = true;
            return Ok(out);
        }
        out.steps = n;
        emit(AgentEvent::Step { n });
        let req = ChatRequest::new(messages.clone()).with_tools(defs.clone());
        let s = call_model(model, &req, cancel, emit, &mut out).await?;
        if s.stopped {
            if !s.text.is_empty() {
                messages.push(assistant(s.text, Vec::new(), s.reasoning));
            }
            out.cancelled = true;
            return Ok(out);
        }
        let calls = s.calls.clone();
        messages.push(assistant(s.text, s.calls, s.reasoning));
        if calls.is_empty() {
            return Ok(out);
        }
        let results = run_calls(&calls, &src, emit, &can_view, images_dir).await;
        let mut shots: Vec<(String, ImageRef)> = Vec::new();
        for (c, r) in calls.iter().zip(results) {
            messages.push(Message::Tool { tool_call_id: c.id.clone(), content: r.content });
            shots.extend(r.shots);
        }
        if !shots.is_empty() {
            let labels: Vec<&str> = shots.iter().map(|(l, _)| l.as_str()).collect();
            let text = format!("{PAGE_VIEW_LEAD}{}", labels.join("；"));
            messages.push(Message::UserImages { text, images: shots.into_iter().map(|(_, r)| r).collect() });
            prune_page_views(messages, KEEP_VIEWED_IMAGES);
        }
        compact(messages, budget);
    }
    if cancel.load(Ordering::SeqCst) {
        out.cancelled = true;
        return Ok(out);
    }
    out.steps = max_steps + 1;
    emit(AgentEvent::Step { n: out.steps });
    messages.push(Message::User(FORCE_FINAL.into()));
    let req = ChatRequest::new(messages.clone());
    let res = call_model(model, &req, cancel, emit, &mut out).await;
    messages.pop();
    let s = res?;
    out.cancelled = s.stopped;
    if !(s.stopped && s.text.is_empty()) {
        messages.push(assistant(s.text, Vec::new(), s.reasoning));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeLibrary, Script, ScriptedModel, answer, tools};
    use serde_json::json;
    use std::sync::Mutex;

    fn recorder() -> (Emit, Arc<Mutex<Vec<AgentEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        (Arc::new(move |e| l2.lock().unwrap().push(e)), log)
    }

    fn start() -> Vec<Message> {
        vec![Message::System("sys".into()), Message::User("问题".into())]
    }

    fn src() -> Arc<dyn PaperSource> {
        Arc::new(FakeLibrary::sample())
    }

    #[tokio::test]
    async fn tool_call_then_answer_with_reasoning_resent() {
        let model = ScriptedModel::new(vec![
            tools("想想", &[("c1", "read_pages", json!({"paper_id": 1, "from": 3})), ("c2", "get_paper", json!({"paper_id": 1}))]),
            answer("第 3 页讲核糖体 [[paper:1#p3]]"),
        ]);
        let (emit, log) = recorder();
        let mut msgs = start();
        let out = run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, None).await.unwrap();
        assert_eq!(out, TurnOutcome { steps: 2, tokens_in: 20, tokens_out: 6, cancelled: false });

        // History: assistant(tool calls + reasoning), two tool results in call order, answer.
        assert_eq!(msgs.len(), 6);
        match &msgs[2] {
            Message::Assistant { text, tool_calls, reasoning } => {
                assert_eq!(text.as_deref(), Some("我查一下。"));
                assert_eq!(tool_calls.len(), 2);
                assert_eq!(reasoning, &Some(Value::String("想想".into())));
            }
            m => panic!("{m:?}"),
        }
        assert!(matches!(&msgs[3], Message::Tool { tool_call_id, content } if tool_call_id == "c1" && content.contains("=== 第 3 页 ===")));
        assert!(matches!(&msgs[4], Message::Tool { tool_call_id, .. } if tool_call_id == "c2"));
        assert!(matches!(&msgs[5], Message::Assistant { text: Some(t), tool_calls, .. } if t.contains("[[paper:1#p3]]") && tool_calls.is_empty()));

        // The second request carries the first step's reasoning verbatim, and tools both times.
        let reqs = model.requests();
        assert_eq!(reqs.len(), 2);
        assert!(reqs.iter().all(|r| r.tools.len() == 10));
        assert_eq!(reqs[1].messages[..5], msgs[..5]);
        // On the wire (OpenAI-compatible): reasoning_content resent, no sampling parameters.
        let body = paperca_llm::build_body("m", &reqs[1]);
        assert_eq!(body["messages"][2]["reasoning_content"], "想想");
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["name"], "read_pages");
        assert_eq!(body["messages"][3]["role"], "tool");
        assert!(body.get("temperature").is_none() && body.get("top_p").is_none());
        assert_eq!(body["tools"].as_array().map(Vec::len), Some(10));

        let log = log.lock().unwrap();
        let kinds: Vec<String> = log.iter().map(|e| serde_json::to_value(e).unwrap()["kind"].as_str().unwrap().to_string()).collect();
        assert_eq!(
            kinds,
            ["step", "reasoning", "text", "tool_start", "tool_start", "tool_end", "tool_end", "step", "text"]
        );
        assert!(log.contains(&AgentEvent::ToolEnd { id: "c1".into(), ok: true, summary: "读了第 3 页".into() }));
    }

    #[tokio::test]
    async fn tool_errors_go_back_to_the_model() {
        let model = ScriptedModel::new(vec![
            tools("r", &[("c1", "read_pages", json!({"paper_id": 77, "from": 1})), ("c2", "no_such_tool", json!({}))]),
            answer("找不到这篇。"),
        ]);
        let (emit, log) = recorder();
        let mut msgs = start();
        let out = run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, None).await.unwrap();
        assert_eq!(out.steps, 2);
        assert!(matches!(&msgs[3], Message::Tool { content, .. } if content == "错误：找不到 paper_id=77 的论文"));
        assert!(matches!(&msgs[4], Message::Tool { content, .. } if content.contains("没有这个工具")));
        let log = log.lock().unwrap();
        assert!(log.iter().any(|e| matches!(e, AgentEvent::ToolEnd { id, ok: false, .. } if id == "c1")));
    }

    #[tokio::test]
    async fn step_budget_forces_a_final_answer_without_tools() {
        let call = || tools("r", &[("c", "list_papers", json!({}))]);
        let model = ScriptedModel::new(vec![call(), call(), call(), answer("根据已有信息……")]);
        let (emit, log) = recorder();
        let mut msgs = start();
        let out = run_turn_with(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, 3, MESSAGE_BUDGET_CHARS, None)
            .await
            .unwrap();
        assert_eq!(out.steps, 4);
        let reqs = model.requests();
        assert_eq!(reqs.len(), 4);
        assert!(reqs[..3].iter().all(|r| !r.tools.is_empty()));
        assert!(reqs[3].tools.is_empty());
        assert_eq!(reqs[3].messages.last(), Some(&Message::User(FORCE_FINAL.into())));
        // The nudge is not kept; the forced answer ends the history.
        assert!(matches!(msgs.last(), Some(Message::Assistant { text: Some(t), tool_calls, .. }) if t.starts_with("根据") && tool_calls.is_empty()));
        assert!(!msgs.contains(&Message::User(FORCE_FINAL.into())));
        assert_eq!(log.lock().unwrap().iter().filter(|e| matches!(e, AgentEvent::Step { .. })).count(), 4);
    }

    #[tokio::test]
    async fn real_budget_is_twelve_steps_plus_the_forced_answer() {
        let mut scripts: Vec<Script> = (0..MAX_STEPS).map(|_| tools("r", &[("c", "list_papers", json!({}))])).collect();
        scripts.push(answer("好"));
        let model = ScriptedModel::new(scripts);
        let (emit, _) = recorder();
        let out = run_turn(&model, src(), &mut start(), &AtomicBool::new(false), &emit, None).await.unwrap();
        assert_eq!(out.steps, MAX_STEPS + 1);
        assert!(model.requests().last().unwrap().tools.is_empty());
    }

    #[tokio::test]
    async fn cancel_stops_at_the_next_event_and_keeps_partial_text() {
        let model = ScriptedModel::new(vec![Script::Events(vec![
            ChatEvent::TextDelta("一半".into()),
            ChatEvent::TextDelta("另一半".into()),
            ChatEvent::ToolCall { id: "c".into(), name: "list_papers".into(), args: json!({}) },
        ])]);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        // Cancel as soon as the first text arrives.
        let emit: Emit = Arc::new(move |e| {
            if matches!(e, AgentEvent::Text { .. }) {
                c2.store(true, Ordering::SeqCst);
            }
            l2.lock().unwrap().push(e);
        });
        let mut msgs = start();
        let out = run_turn(&model, src(), &mut msgs, &cancel, &emit, None).await.unwrap();
        assert!(out.cancelled);
        assert_eq!(out.steps, 1);
        assert_eq!(msgs.last(), Some(&Message::Assistant { text: Some("一半".into()), tool_calls: vec![], reasoning: None }));
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ToolStart { .. })));

        // Already cancelled before the turn: no model call at all.
        let model = ScriptedModel::new(vec![answer("x")]);
        let out = run_turn(&model, src(), &mut start(), &AtomicBool::new(true), &emit, None).await.unwrap();
        assert!(out.cancelled && out.steps == 0 && model.requests().is_empty());
    }

    #[tokio::test]
    async fn model_failure_is_an_error() {
        let model = ScriptedModel::new(vec![Script::Fail("429 rate limited".into())]);
        let (emit, _) = recorder();
        let err = run_turn(&model, src(), &mut start(), &AtomicBool::new(false), &emit, None).await.unwrap_err();
        assert!(err.contains("429"));
    }

    #[test]
    fn long_results_are_capped_and_old_ones_compacted() {
        let long = "字".repeat(MAX_TOOL_RESULT_CHARS + 50);
        let c = cap(long);
        assert!(c.ends_with(TRUNCATED));
        assert_eq!(c.chars().count(), MAX_TOOL_RESULT_CHARS + TRUNCATED.chars().count());

        let call = |id: &str| ToolCall { id: id.into(), name: "read_pages".into(), args: json!({"paper_id": 1, "from": 3}) };
        let mut msgs = vec![
            Message::User("q".into()),
            Message::Assistant { text: None, tool_calls: vec![call("a"), call("b")], reasoning: None },
            Message::Tool { tool_call_id: "a".into(), content: "x".repeat(600) },
            Message::Tool { tool_call_id: "b".into(), content: "y".repeat(600) },
        ];
        compact(&mut msgs, 900);
        match &msgs[2] {
            Message::Tool { content, .. } => {
                assert!(content.starts_with(OMITTED));
                assert!(content.contains("read_pages") && content.contains("\"from\":3"));
            }
            m => panic!("{m:?}"),
        }
        assert!(matches!(&msgs[3], Message::Tool { content, .. } if content.starts_with('y')));
        let before = msgs.clone();
        compact(&mut msgs, 10_000);
        assert_eq!(msgs, before);
    }

    fn view_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("paperca-turn-{name}-{}", std::process::id()))
    }

    struct Blind(ScriptedModel);

    impl Model for Blind {
        fn chat<'a>(&'a self, req: &'a ChatRequest, on_event: crate::model::EventSink<'a>) -> futures::future::BoxFuture<'a, Result<(), String>> {
            self.0.chat(req, on_event)
        }
        fn image_input(&self) -> Result<(), String> {
            Err("当前助手模型（DeepSeek）不支持图片输入。".into())
        }
    }

    #[tokio::test]
    async fn viewed_pages_follow_the_tool_results_as_a_picture_message() {
        let dir = view_dir("seq");
        let model = ScriptedModel::new(vec![
            tools("看图", &[("v1", "view_pages", json!({"paper_id": 1, "pages": [3, 4]})), ("g1", "get_paper", json!({"paper_id": 1}))]),
            answer("图 2 是核糖体 [[paper:1#p3]]"),
        ]);
        let (emit, log) = recorder();
        let mut msgs = start();
        run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, Some(&dir)).await.unwrap();

        // assistant(tool calls) -> tool v1 -> tool g1 -> user pictures -> answer.
        assert_eq!(msgs.len(), 7, "{msgs:?}");
        assert!(matches!(&msgs[3], Message::Tool { tool_call_id, content } if tool_call_id == "v1" && content.contains("画成图片") && content.contains("第 3、4 页")));
        assert!(matches!(&msgs[4], Message::Tool { tool_call_id, .. } if tool_call_id == "g1"));
        let Message::UserImages { text, images } = &msgs[5] else { panic!("{:?}", msgs[5]) };
        assert!(text.starts_with(PAGE_VIEW_MARK) && text.contains("[paper:1] 第 3 页；[paper:1] 第 4 页"));
        assert_eq!(images.len(), 2);
        assert_eq!(images[0], images[1], "the fake renders both pages alike: one file");
        assert_eq!(std::fs::read(&images[0].path).unwrap(), crate::testing::FAKE_PNG);
        assert!(is_page_view(&msgs[5]) && !is_page_view(&msgs[1]));
        assert!(log.lock().unwrap().contains(&AgentEvent::ToolEnd { id: "v1".into(), ok: true, summary: "看了《Cryo-EM of ribosomes》第 3、4 页".into() }));

        // The second request carries the pictures, and on the wire they are image_url parts
        // after the tool messages, with the first step's reasoning resent verbatim.
        let body = paperca_llm::build_body("m", &model.requests()[1]);
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m[2]["reasoning_content"], "看图");
        assert_eq!((m[3]["role"].as_str(), m[4]["role"].as_str(), m[5]["role"].as_str()), (Some("tool"), Some("tool"), Some("user")));
        let parts = m[5]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
        assert_eq!(parts.len(), 3);
        assert!(body.get("temperature").is_none() && body.get("top_p").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_model_without_pictures_gets_an_error_and_no_rendering() {
        let dir = view_dir("blind");
        let model = Blind(ScriptedModel::new(vec![tools("r", &[("v", "view_pages", json!({"paper_id": 1, "pages": [1]}))]), answer("只能读文字")]));
        let (emit, log) = recorder();
        let mut msgs = start();
        run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, Some(&dir)).await.unwrap();
        assert!(matches!(&msgs[3], Message::Tool { content, .. } if content.starts_with("错误：当前助手模型（DeepSeek）不支持图片输入") && content.contains("read_pages")));
        assert!(!msgs.iter().any(|m| matches!(m, Message::UserImages { .. })));
        assert!(log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ToolEnd { ok: false, summary, .. } if summary == "当前模型不能看图")));
        assert!(!dir.exists(), "nothing was drawn or stored");

        // No place to keep the pictures: an error for the model, not a broken history.
        let model = ScriptedModel::new(vec![tools("r", &[("v", "view_pages", json!({"paper_id": 1, "pages": [1]}))]), answer("好")]);
        let mut msgs = start();
        run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, None).await.unwrap();
        assert!(matches!(&msgs[3], Message::Tool { content, .. } if content.starts_with("错误：")));
        assert!(!msgs.iter().any(|m| matches!(m, Message::UserImages { .. })));
    }

    #[test]
    fn old_page_pictures_become_a_text_note() {
        let pic = |label: &str, n: usize| Message::UserImages {
            text: format!("{PAGE_VIEW_LEAD}{label}"),
            images: (0..n).map(|i| ImageRef { path: format!("/d/{label}{i}.png"), mime: "image/png".into() }).collect(),
        };
        let own = Message::UserImages { text: "我自己的图".into(), images: vec![ImageRef { path: "/d/u.png".into(), mime: "image/png".into() }] };
        let mut msgs = vec![own.clone(), pic("[paper:1] 第 1 页", 1), pic("[paper:2] 第 5 页；[paper:2] 第 6 页", 2), pic("[paper:3] 第 9 页", 1)];
        prune_page_views(&mut msgs, 3);
        assert!(matches!(&msgs[1], Message::User(t) if t.starts_with(PAGE_VIEW_MARK) && t.contains("[paper:1] 第 1 页") && t.contains("view_pages")));
        assert!(matches!(&msgs[2], Message::UserImages { images, .. } if images.len() == 2) && matches!(&msgs[3], Message::UserImages { .. }));
        assert!(is_page_view(&msgs[1]), "the note is still not a question");
        prune_page_views(&mut msgs, 0);
        assert_eq!(msgs[0], own, "the user's own pictures are never touched");
        assert!(msgs[1..].iter().all(|m| matches!(m, Message::User(_))));
        let before = msgs.clone();
        prune_page_views(&mut msgs, 0);
        assert_eq!(msgs, before);
    }

    #[tokio::test]
    async fn the_next_turn_starts_without_the_earlier_pictures() {
        let dir = view_dir("next");
        let model = ScriptedModel::new(vec![tools("r", &[("v", "view_pages", json!({"paper_id": 1, "pages": [2]}))]), answer("第一轮"), answer("第二轮")]);
        let (emit, _) = recorder();
        let mut msgs = start();
        run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, Some(&dir)).await.unwrap();
        assert!(msgs.iter().any(|m| matches!(m, Message::UserImages { .. })));
        msgs.push(Message::User("再问".into()));
        run_turn(&model, src(), &mut msgs, &AtomicBool::new(false), &emit, Some(&dir)).await.unwrap();
        let last = model.requests().pop().unwrap();
        assert!(!last.messages.iter().any(|m| matches!(m, Message::UserImages { .. })));
        assert!(last.messages.iter().any(|m| matches!(m, Message::User(t) if t.contains("较早看过的页面图片已省略") && t.contains("[paper:1] 第 2 页"))));
        let _ = std::fs::remove_dir_all(dir);
    }
}
