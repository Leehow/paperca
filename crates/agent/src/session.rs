//! Sessions (`agent_send` / `agent_cancel` / `agent_reset`): full message history per session
//! id, one running turn per session. With a store ([`Agent::with_store`]) every conversation
//! is kept in `agent_sessions` / `agent_messages` (DESIGN §10.1): the id is its row id, each
//! finished turn's messages are appended verbatim (reasoning payloads included), and a
//! conversation not in memory is loaded back when it is continued.

use crate::external::{self, Backend, Choice, ExternalConfig};
use crate::model::Model;
use crate::prompt::{SYSTEM_PROMPT, user_message};
use crate::source::PaperSource;
use crate::turn::{Emit, is_page_view, run_turn};
use crate::wire::{AgentContext, AgentEvent};
use crate::images::{self, ImagePayload};
use paperca_llm::{ImageRef, Message};
use std::collections::HashMap;
use std::path::PathBuf;
use paperca_store::Store;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct Session {
    messages: tokio::sync::Mutex<Vec<Message>>,
    running: AtomicBool,
    cancel: AtomicBool,
    /// Messages already in the store.
    stored: AtomicUsize,
    /// An external agent answers this conversation (`None`: our own), with its conversation id.
    backend: Mutex<Option<Backend>>,
    thread: Mutex<Option<String>>,
}

fn parse_scope(json: Option<&str>) -> (Option<Backend>, Option<String>) {
    let v: serde_json::Value = json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
    (v["backend"].as_str().and_then(Backend::parse), v["thread"].as_str().map(str::to_string))
}

fn role_of(m: &Message) -> &'static str {
    match m {
        Message::System(_) => "system",
        Message::User(_) | Message::UserImages { .. } => "user",
        Message::Assistant { .. } => "assistant",
        Message::Tool { .. } => "tool",
    }
}

/// The user's own words of a stored user message (the UI context follows a marker).
pub fn user_text(stored: &str) -> &str {
    stored.split("\n\n【界面上下文】").next().unwrap_or(stored).trim()
}

fn user_message_with(text: String, images: Vec<ImageRef>) -> Message {
    if images.is_empty() { Message::User(text) } else { Message::UserImages { text, images } }
}

/// A conversation as the UI lists it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub at: i64,
    /// "codex" / "grok"; absent for our own agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<&'static str>,
}

/// One past exchange, rebuilt from stored messages for display.
#[derive(Debug, Clone, serde::Serialize)]
pub struct HistoryTurn {
    pub q: String,
    /// Stored pictures sent with the question (file names, see [`Agent::image_data_url`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub items: Vec<HistoryItem>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HistoryItem {
    Text { text: String },
    Tool { id: String, name: String, args: serde_json::Value },
}

/// Clears `running` however the turn ends (including a dropped future).
struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Settings key of the model (`what = "model"`) or effort chosen for an external agent.
fn choice_key(b: Backend, what: &str) -> String {
    format!("agent.{}.{what}", b.as_str())
}

pub struct Agent {
    model: Arc<dyn Model>,
    source: Arc<dyn PaperSource>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    next_id: AtomicU64,
    store: Option<Store>,
    external: Option<ExternalConfig>,
    /// Where pictures sent with messages are kept (none: pictures are refused).
    images_dir: Option<PathBuf>,
}

impl Agent {
    pub fn new(model: Arc<dyn Model>, source: Arc<dyn PaperSource>) -> Self {
        Agent { model, source, sessions: Mutex::new(HashMap::new()), next_id: AtomicU64::new(1), store: None, external: None, images_dir: None }
    }

    /// Conversations are kept in `store` and survive restarts.
    pub fn with_store(model: Arc<dyn Model>, source: Arc<dyn PaperSource>, store: Store) -> Self {
        Agent { store: Some(store), ..Agent::new(model, source) }
    }

    /// The model and effort chosen for Codex / Grok in the settings (unset: its own default).
    pub fn external_choice(&self, b: Backend) -> Choice {
        let get = |k: &str| self.store.as_ref()?.settings().get::<String>(&choice_key(b, k)).ok().flatten().filter(|m| !m.is_empty());
        Choice { model: get("model"), effort: get("effort") }
    }

    /// Choose the model and effort Codex / Grok answers with (`None`: back to its own
    /// default). Applies from the next message, in running conversations too.
    pub fn set_external_choice(&self, b: Backend, choice: &Choice) -> Result<(), String> {
        let store = self.store.as_ref().ok_or("这里没有设置可存")?;
        for (k, v) in [("model", &choice.model), ("effort", &choice.effort)] {
            match v.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                Some(m) => store.settings().set(&choice_key(b, k), m),
                None => store.settings().delete(&choice_key(b, k)),
            }
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Codex and Grok can answer too, run in `cfg`'s workspace ([`crate::external`]).
    pub fn with_external(mut self, cfg: ExternalConfig) -> Self {
        self.external = Some(cfg);
        self
    }

    /// Keep pictures sent with messages in `dir`.
    pub fn with_images_dir(mut self, dir: PathBuf) -> Self {
        self.images_dir = Some(dir);
        self
    }

    /// A stored picture (by the file name in [`HistoryTurn::images`]) as a `data:` URL.
    pub fn image_data_url(&self, name: &str) -> Result<String, String> {
        images::data_url(self.images_dir.as_ref().ok_or("这里没有图片可看")?, name)
    }

    pub fn external(&self) -> Option<&ExternalConfig> {
        self.external.as_ref()
    }

    /// A stored conversation loaded into memory.
    fn load(&self, id: &str) -> Option<Arc<Session>> {
        let store = self.store.as_ref()?;
        let rows = store.agent_sessions().messages(id.parse().ok()?).ok()??;
        let msgs: Vec<Message> = rows.iter().filter_map(|j| serde_json::from_str(j).ok()).collect();
        let (backend, thread) = parse_scope(store.agent_sessions().scope(id.parse().ok()?).ok().flatten().as_deref());
        let s = Arc::new(Session {
            stored: AtomicUsize::new(msgs.len()),
            messages: tokio::sync::Mutex::new(msgs),
            backend: Mutex::new(backend),
            thread: Mutex::new(thread),
            ..Default::default()
        });
        Some(s)
    }

    fn session(&self, id: Option<String>, first_text: &str, backend: Option<Backend>) -> (String, Arc<Session>) {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = id.as_ref().and_then(|id| map.get(id)) {
            return (id.clone().unwrap(), s.clone());
        }
        if let Some(id) = id
            && let Some(s) = self.load(&id)
        {
            map.insert(id.clone(), s.clone());
            return (id, s);
        }
        let title: String = first_text.trim().chars().take(40).collect();
        let id = match self.store.as_ref().map(|st| st.agent_sessions().create(&title)) {
            Some(Ok(n)) => n.to_string(),
            _ => {
                let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                format!("s-{ms:x}-{}", self.next_id.fetch_add(1, Ordering::SeqCst))
            }
        };
        let s = Arc::new(Session { backend: Mutex::new(backend), ..Default::default() });
        if backend.is_some() {
            self.save_scope(&id, &s);
        }
        map.insert(id.clone(), s.clone());
        (id, s)
    }

    fn save_scope(&self, id: &str, s: &Session) {
        let (Some(store), Ok(n)) = (self.store.as_ref(), id.parse::<i64>()) else { return };
        let backend = *s.backend.lock().unwrap_or_else(|e| e.into_inner());
        let thread = s.thread.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let scope = serde_json::json!({ "backend": backend.map(Backend::as_str), "thread": thread });
        let _ = store.agent_sessions().set_scope(n, &scope.to_string());
    }

    /// Append what the store does not have yet.
    fn persist(&self, id: &str, session: &Session, messages: &[Message]) {
        let (Some(store), Ok(n)) = (self.store.as_ref(), id.parse::<i64>()) else { return };
        let from = session.stored.load(Ordering::SeqCst).min(messages.len());
        let rows: Vec<(String, String)> = messages[from..]
            .iter()
            .filter_map(|m| serde_json::to_string(m).ok().map(|j| (role_of(m).to_string(), j)))
            .collect();
        if rows.is_empty() {
            return;
        }
        match store.agent_sessions().append(n, &rows) {
            Ok(()) => session.stored.store(messages.len(), Ordering::SeqCst),
            Err(e) => eprintln!("saving the conversation failed: {e}"),
        }
    }

    /// Stored conversations, most recent first.
    pub fn list(&self, limit: i64) -> Vec<SessionInfo> {
        let Some(store) = self.store.as_ref() else { return Vec::new() };
        store
            .agent_sessions()
            .list(limit)
            .unwrap_or_default()
            .into_iter()
            .map(|r| SessionInfo {
                id: r.id.to_string(),
                title: r.title,
                at: r.at,
                backend: parse_scope(r.scope.as_deref()).0.map(Backend::as_str),
            })
            .collect()
    }

    /// A conversation for display: each user question with the answer text and tool calls.
    pub async fn history(&self, id: &str) -> Option<Vec<HistoryTurn>> {
        let s = self.get(id).or_else(|| self.load(id))?;
        let msgs = s.messages.lock().await;
        let mut out: Vec<HistoryTurn> = Vec::new();
        for m in msgs.iter().filter(|m| !is_page_view(m)) {
            match m {
                Message::User(u) => out.push(HistoryTurn { q: user_text(u).to_string(), images: Vec::new(), items: Vec::new() }),
                Message::UserImages { text, images } => {
                    out.push(HistoryTurn { q: user_text(text).to_string(), images: images.iter().map(images::file_name).collect(), items: Vec::new() })
                }
                Message::Assistant { text, tool_calls, .. } => {
                    let Some(t) = out.last_mut() else { continue };
                    if let Some(x) = text.as_ref().filter(|x| !x.trim().is_empty()) {
                        t.items.push(HistoryItem::Text { text: x.clone() });
                    }
                    for c in tool_calls {
                        t.items.push(HistoryItem::Tool { id: c.id.clone(), name: c.name.clone(), args: c.args.clone() });
                    }
                }
                _ => {}
            }
        }
        Some(out)
    }

    /// Take the `n`-th question (0-based, counting the stored ones) out of a conversation,
    /// with everything that answered it, in memory and in the store. The rest is kept as it
    /// was, reasoning payloads included. For Codex / Grok only our record changes: their own
    /// conversation still has it.
    pub async fn delete_turn(&self, id: &str, n: usize) -> Result<(), String> {
        let s = self.get(id).or_else(|| self.load(id)).ok_or("找不到这个对话")?;
        if s.running.load(Ordering::SeqCst) {
            return Err("这个对话还在回答，等它结束或先停止".into());
        }
        let mut msgs = s.messages.lock().await;
        let asks: Vec<usize> = msgs.iter().enumerate().filter(|(_, m)| matches!(m, Message::User(_) | Message::UserImages { .. }) && !is_page_view(m)).map(|(i, _)| i).collect();
        let &from = asks.get(n).ok_or("这条消息已经不在了")?;
        let to = asks.get(n + 1).copied().unwrap_or(msgs.len());
        msgs.drain(from..to);
        if let (Some(store), Ok(sid)) = (self.store.as_ref(), id.parse::<i64>()) {
            let rows: Vec<(String, String)> =
                msgs.iter().filter_map(|m| serde_json::to_string(m).ok().map(|j| (role_of(m).to_string(), j))).collect();
            store.agent_sessions().replace(sid, &rows).map_err(|e| e.to_string())?;
            s.stored.store(msgs.len(), Ordering::SeqCst);
        }
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string(), s.clone());
        Ok(())
    }

    /// Forget a conversation for good (memory and store).
    pub fn delete(&self, id: &str) {
        self.reset(id);
        if let (Some(store), Ok(n)) = (self.store.as_ref(), id.parse::<i64>()) {
            let _ = store.agent_sessions().delete(n);
        }
    }

    fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    /// One user message → one turn. Returns the session id (a new one when `session_id` is
    /// `None` or unknown) after `done` or `error` has been emitted. Errs without emitting
    /// anything when the session already has a running turn. A failed turn is dropped from
    /// the history, so the user can simply send the message again.
    pub async fn send(&self, session_id: Option<String>, text: &str, ctx: &AgentContext, emit: Emit) -> Result<String, String> {
        self.send_with(session_id, None, text, &[], ctx, emit).await
    }

    /// [`Agent::send`], with the agent that answers a new conversation (`None`: our own). A
    /// conversation keeps the agent it started with. `pictures` go with the message to whoever
    /// answers (an error, nothing sent, when that one cannot take pictures).
    pub async fn send_with(
        &self,
        session_id: Option<String>,
        backend: Option<Backend>,
        text: &str,
        pictures: &[ImagePayload],
        ctx: &AgentContext,
        emit: Emit,
    ) -> Result<String, String> {
        if text.trim().is_empty() && pictures.is_empty() {
            return Err("消息是空的".into());
        }
        let text = if text.trim().is_empty() { "（见图）" } else { text };
        if backend.is_some() && self.external.is_none() {
            return Err("这里没有配置外部助手".into());
        }
        let (id, session) = self.session(session_id, text, backend);
        let backend = *session.backend.lock().unwrap_or_else(|e| e.into_inner());
        if session.running.swap(true, Ordering::SeqCst) {
            return Err("这个对话还在回答上一条消息，请等它结束或先停止".into());
        }
        let _running = Running(&session.running);
        session.cancel.store(false, Ordering::SeqCst);
        let mut messages = session.messages.lock().await;
        let mut images: Vec<ImageRef> = Vec::new();
        if !pictures.is_empty() {
            if backend.is_none() {
                self.model.image_input()?;
            }
            let dir = self.images_dir.as_ref().ok_or("这里不能带图片")?;
            images = images::save(dir, pictures)?;
        }
        if let (Some(b), Some(cfg)) = (backend, self.external.as_ref()) {
            let user = user_message(text, ctx);
            let resume = session.thread.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let rec = external::run_turn(cfg, b, resume.as_deref(), &self.external_choice(b), &user, &images, &session.cancel, &emit).await;
            let cancelled = session.cancel.load(Ordering::SeqCst);
            if let Some(e) = rec.error.as_ref().filter(|_| !cancelled && rec.text.is_empty()) {
                emit(AgentEvent::Error { message: e.clone() });
                return Ok(id);
            }
            if rec.thread.is_some() && rec.thread != resume {
                *session.thread.lock().unwrap_or_else(|e| e.into_inner()) = rec.thread.clone();
                self.save_scope(&id, &session);
            }
            messages.push(user_message_with(user, images));
            messages.push(Message::Assistant { text: Some(rec.text), tool_calls: rec.tools, reasoning: None });
            self.persist(&id, &session, &messages);
            emit(AgentEvent::Done { steps: rec.steps, tokens_in: rec.tokens_in, tokens_out: rec.tokens_out, cancelled });
            return Ok(id);
        }
        if messages.is_empty() {
            messages.push(Message::System(SYSTEM_PROMPT.into()));
        }
        let before = messages.len();
        messages.push(user_message_with(user_message(text, ctx), images));
        match run_turn(self.model.as_ref(), self.source.clone(), &mut messages, &session.cancel, &emit, self.images_dir.as_deref()).await {
            Ok(o) => {
                self.persist(&id, &session, &messages);
                emit(AgentEvent::Done {
                    steps: o.steps,
                    tokens_in: o.tokens_in,
                    tokens_out: o.tokens_out,
                    cancelled: o.cancelled,
                })
            }
            Err(message) => {
                messages.truncate(before);
                emit(AgentEvent::Error { message });
            }
        }
        Ok(id)
    }

    /// Stop the running turn at its next event (`done` follows with `cancelled: true`).
    /// No-op when nothing runs or the session is unknown.
    pub fn cancel(&self, session_id: &str) {
        if let Some(s) = self.get(session_id)
            && s.running.load(Ordering::SeqCst)
        {
            s.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Drop the session from memory (it stays in the store: [`Agent::delete`] removes it). A
    /// running turn is cancelled and finishes detached.
    pub fn reset(&self, session_id: &str) {
        let removed = self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        if let Some(s) = removed {
            s.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Message count of a session (system prompt included); `None` if unknown.
    pub async fn history_len(&self, session_id: &str) -> Option<usize> {
        Some(self.get(session_id)?.messages.lock().await.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventSink;
    use crate::testing::{FakeLibrary, ScriptedModel, answer, tools};
    use futures::future::BoxFuture;
    use paperca_llm::{ChatEvent, ChatRequest};
    use serde_json::json;

    fn recorder() -> (Emit, Arc<Mutex<Vec<AgentEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        (Arc::new(move |e| l2.lock().unwrap().push(e)), log)
    }

    fn agent(model: Arc<dyn Model>) -> Agent {
        Agent::new(model, Arc::new(FakeLibrary::sample()))
    }

    #[tokio::test]
    async fn sessions_keep_history_and_reset_forgets_it() {
        let model = Arc::new(ScriptedModel::new(vec![
            tools("r", &[("c1", "search_library", json!({"query": "cryo"}))]),
            answer("找到两篇 [[paper:1]]"),
            answer("第二个回答"),
        ]));
        let a = agent(model.clone());
        let (emit, log) = recorder();
        let id = a.send(None, "库里有冷冻电镜的论文吗", &AgentContext::default(), emit.clone()).await.unwrap();
        // system, user, assistant(tools), tool, assistant
        assert_eq!(a.history_len(&id).await, Some(5));
        assert_eq!(
            log.lock().unwrap().last(),
            Some(&AgentEvent::Done { steps: 2, tokens_in: 20, tokens_out: 6, cancelled: false })
        );

        let same = a.send(Some(id.clone()), "再说说", &AgentContext::default(), emit.clone()).await.unwrap();
        assert_eq!(same, id);
        let reqs = model.requests();
        let last = reqs.last().unwrap();
        assert_eq!(last.messages.len(), 6);
        assert!(matches!(&last.messages[0], Message::System(s) if s == SYSTEM_PROMPT));
        assert_eq!(last.messages.iter().filter(|m| matches!(m, Message::System(_))).count(), 1);
        assert!(matches!(&last.messages[5], Message::User(u) if u.starts_with("再说说\n\n【界面上下文】")));

        a.reset(&id);
        assert_eq!(a.history_len(&id).await, None);
        let unknown = a.send(Some(id.clone()), "hi", &AgentContext::default(), emit).await;
        // Script exhausted → error event, but a fresh session id comes back.
        let new_id = unknown.unwrap();
        assert_ne!(new_id, id);
        assert!(matches!(log.lock().unwrap().last(), Some(AgentEvent::Error { .. })));
        assert_eq!(a.history_len(&new_id).await, Some(1), "failed turn is rolled back");
    }

    #[tokio::test]
    async fn stored_conversations_survive_a_restart_and_continue() {
        let store = paperca_store::Store::open_in_memory().unwrap();
        let model = Arc::new(ScriptedModel::new(vec![
            tools("r", &[("c1", "search_library", json!({"query": "二次电子"}))]),
            answer("找到 [[paper:1]]"),
            answer("接着说"),
        ]));
        let (emit, _log) = recorder();
        let a = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store.clone());
        let id = a.send(None, "李雪明那篇二次电子的文章", &AgentContext::default(), emit.clone()).await.unwrap();
        assert!(id.parse::<i64>().is_ok(), "the store's row id");
        let listed = a.list(10);
        assert_eq!((listed.len(), listed[0].title.as_str()), (1, "李雪明那篇二次电子的文章"));

        // a new process: nothing in memory, the store has it all
        let b = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store.clone());
        let h = b.history(&id).await.unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].q, "李雪明那篇二次电子的文章", "the UI context is not shown");
        assert!(matches!(&h[0].items[1], HistoryItem::Tool { name, .. } if name == "search_library"));
        assert!(matches!(h[0].items.last(), Some(HistoryItem::Text { text }) if text.contains("paper:1")));
        assert_eq!(b.send(Some(id.clone()), "再说说", &AgentContext::default(), emit).await.unwrap(), id);
        let last = model.requests().last().unwrap().clone();
        assert_eq!(last.messages.len(), 6, "the whole stored history went back to the model");
        assert_eq!(store.agent_sessions().messages(id.parse().unwrap()).unwrap().unwrap().len(), 7);

        // Take the first question (and its tool call and answer) out: the second one stays.
        b.delete_turn(&id, 0).await.unwrap();
        let h = b.history(&id).await.unwrap();
        assert_eq!((h.len(), h[0].q.as_str()), (1, "再说说"));
        let rows = store.agent_sessions().messages(id.parse().unwrap()).unwrap().unwrap();
        assert_eq!(rows.len(), 3, "system, the second question and its answer");
        let c = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store.clone());
        assert_eq!(c.history(&id).await.unwrap().len(), 1, "gone from the store too");
        assert!(b.delete_turn(&id, 5).await.is_err());

        b.delete(&id);
        assert!(b.list(10).is_empty());
        assert!(b.history(&id).await.is_none());
    }

    /// The model of the test below: takes no pictures.
    struct BlindModel(ScriptedModel);

    impl Model for BlindModel {
        fn chat<'a>(&'a self, req: &'a ChatRequest, on_event: EventSink<'a>) -> BoxFuture<'a, Result<(), String>> {
            self.0.chat(req, on_event)
        }
        fn image_input(&self) -> Result<(), String> {
            Err("当前助手模型不支持图片输入".into())
        }
    }

    fn png_payload() -> ImagePayload {
        use base64::Engine as _;
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
        ImagePayload { data: base64::engine::general_purpose::STANDARD.encode(png) }
    }

    #[tokio::test]
    async fn pictures_go_to_the_model_and_come_back_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("paperca-sess-img-{}", std::process::id()));
        let store = paperca_store::Store::open_in_memory().unwrap();
        let model = Arc::new(ScriptedModel::new(vec![answer("看到了"), answer("还在")]));
        let (emit, _log) = recorder();
        let a = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store.clone()).with_images_dir(dir.clone());
        let id = a.send_with(None, None, "", &[png_payload()], &AgentContext::default(), emit.clone()).await.unwrap();
        let req = model.requests()[0].clone();
        let Message::UserImages { text, images } = req.messages.last().unwrap() else { panic!("no picture message") };
        assert!(text.starts_with("（见图）\n\n【界面上下文】"));
        assert_eq!((images.len(), images[0].mime.as_str()), (1, "image/png"));
        assert!(std::path::Path::new(&images[0].path).exists());

        // stored with a reference to the file only; a new process shows it and continues
        let rows = store.agent_sessions().messages(id.parse().unwrap()).unwrap().unwrap();
        assert!(rows[1].contains("UserImages") && rows[1].contains(".png") && !rows[1].contains("AQID"), "a reference, not bytes");
        let b = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store).with_images_dir(dir.clone());
        let h = b.history(&id).await.unwrap();
        assert_eq!((h[0].q.as_str(), h[0].images.len()), ("（见图）", 1));
        assert!(b.image_data_url(&h[0].images[0]).unwrap().starts_with("data:image/png;base64,"));
        assert!(b.image_data_url("../../etc/passwd").is_err());
        b.send(Some(id.clone()), "再说", &AgentContext::default(), emit.clone()).await.unwrap();
        assert!(matches!(model.requests()[1].messages[1], Message::UserImages { .. }), "the picture stays in the history");

        // no picture folder, or a model that cannot see: refused, nothing sent
        let plain = agent(model.clone());
        assert!(plain.send_with(None, None, "q", &[png_payload()], &AgentContext::default(), emit.clone()).await.is_err());
        let blind = Agent::new(Arc::new(BlindModel(ScriptedModel::new(vec![]))), Arc::new(FakeLibrary::sample())).with_images_dir(dir.clone());
        let e = blind.send_with(None, None, "q", &[png_payload()], &AgentContext::default(), emit).await.unwrap_err();
        assert!(e.contains("不支持图片"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Streams one text delta, then waits until released.
    struct Gate(tokio::sync::Notify);

    impl Model for Gate {
        fn chat<'a>(&'a self, _req: &'a ChatRequest, on_event: EventSink<'a>) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let _ = on_event(&ChatEvent::TextDelta("……".into()));
                self.0.notified().await;
                let _ = on_event(&ChatEvent::TextDelta("后面".into()));
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn one_turn_at_a_time_and_cancel() {
        let gate = Arc::new(Gate(tokio::sync::Notify::new()));
        let a = Arc::new(agent(gate.clone()));
        let (emit, log) = recorder();
        let (a2, e2) = (a.clone(), emit.clone());
        let (id, _) = a.session(None, "q", None);
        let id2 = id.clone();
        let first = tokio::spawn(async move { a2.send(Some(id2), "第一条", &AgentContext::default(), e2).await });
        while !log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::Text { .. })) {
            tokio::task::yield_now().await;
        }
        let busy = a.send(Some(id.clone()), "第二条", &AgentContext::default(), emit.clone()).await;
        assert!(busy.is_err());

        a.cancel(&id);
        gate.0.notify_one();
        assert_eq!(first.await.unwrap().unwrap(), id);
        let events = log.lock().unwrap().clone();
        assert!(matches!(events.last(), Some(AgentEvent::Done { cancelled: true, steps: 1, .. })));
        assert!(!events.iter().any(|e| e == &AgentEvent::Text { text: "后面".into() }));
        // system, user, partial assistant text
        assert_eq!(a.history_len(&id).await, Some(3));
        assert!(a.send(None, "  ", &AgentContext::default(), emit).await.is_err());
    }

    #[tokio::test]
    async fn page_pictures_are_not_questions_in_the_history() {
        let dir = std::env::temp_dir().join(format!("paperca-sess-view-{}", std::process::id()));
        let store = paperca_store::Store::open_in_memory().unwrap();
        let model = Arc::new(ScriptedModel::new(vec![
            tools("r", &[("v", "view_pages", json!({"paper_id": 1, "pages": [2]}))]),
            answer("图里是核糖体"),
            answer("还有别的"),
        ]));
        let (emit, _log) = recorder();
        let a = Agent::with_store(model.clone(), Arc::new(FakeLibrary::sample()), store).with_images_dir(dir.clone());
        let id = a.send(None, "图 1 画的什么", &AgentContext::default(), emit.clone()).await.unwrap();
        a.send(Some(id.clone()), "再问", &AgentContext::default(), emit).await.unwrap();
        // 3 turn-1 messages + picture message + answer, then the second question and answer.
        assert!(a.history_len(&id).await.unwrap() >= 8);
        let h = a.history(&id).await.unwrap();
        assert_eq!(h.iter().map(|t| t.q.as_str()).collect::<Vec<_>>(), ["图 1 画的什么", "再问"]);
        assert!(h[0].images.is_empty());
        a.delete_turn(&id, 1).await.unwrap();
        a.delete_turn(&id, 0).await.unwrap();
        assert_eq!(a.history(&id).await.unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
