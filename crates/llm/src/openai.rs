//! OpenAI Chat Completions protocol over SSE.

use crate::error::{Error, Result};
use crate::protocol::{ChatProtocol, Target};
use crate::secrets::Secret;
use crate::types::*;
use eventsource_stream::Eventsource;
use futures::stream::{self, BoxStream};
use futures::{Stream, StreamExt, TryStreamExt};
use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::pin::Pin;

#[derive(Debug, Clone, Default)]
pub struct OpenAiChat;

/// Build the JSON request body. Never contains `temperature`/`top_p`.
pub fn build_body(model: &str, req: &ChatRequest) -> Value {
    let messages: Vec<Value> = req.messages.iter().map(message_json).collect();
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": req.max_tokens,
    });
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.parameters,
                }})
            })
            .collect::<Vec<_>>()
            .into();
    }
    body
}

fn message_json(m: &Message) -> Value {
    match m {
        Message::System(s) => json!({"role": "system", "content": s}),
        Message::User(s) => json!({"role": "user", "content": s}),
        Message::UserImages { text, images } => user_images_json(text, images),
        Message::Tool {
            tool_call_id,
            content,
        } => json!({"role": "tool", "tool_call_id": tool_call_id, "content": content}),
        Message::Assistant {
            text,
            tool_calls,
            reasoning,
        } => {
            let mut v = json!({"role": "assistant", "content": text.clone().unwrap_or_default()});
            if !tool_calls.is_empty() {
                v["tool_calls"] = tool_calls
                    .iter()
                    .map(|c| {
                        json!({"id": c.id, "type": "function", "function": {
                            "name": c.name,
                            "arguments": serde_json::to_string(&c.args).unwrap_or_else(|_| "{}".into()),
                        }})
                    })
                    .collect::<Vec<_>>()
                    .into();
            }
            if let Some(r) = reasoning {
                v["reasoning_content"] = r.clone();
            }
            v
        }
    }
}

/// Text plus one `image_url` part (a base64 data URL) per picture. A picture whose file is
/// gone is replaced by a note, so an old conversation still goes through.
fn user_images_json(text: &str, images: &[ImageRef]) -> Value {
    use base64::Engine as _;
    let mut parts = vec![json!({"type": "text", "text": text})];
    for img in images {
        parts.push(match std::fs::read(&img.path) {
            Ok(bytes) => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{b64}", img.mime)}})
            }
            Err(_) => json!({"type": "text", "text": "[一张图片的文件已经不在了]"}),
        });
    }
    json!({"role": "user", "content": parts})
}

impl ChatProtocol for OpenAiChat {
    fn stream(
        &self,
        http: &reqwest::Client,
        target: &Target,
        key: Option<&Secret>,
        req: &ChatRequest,
    ) -> BoxStream<'static, Result<ChatEvent>> {
        let url = format!("{}/chat/completions", target.base_url.trim_end_matches('/'));
        let body = build_body(&target.model, req);
        let headers = target.headers.clone();
        let key = key.cloned();
        let http = http.clone();

        let send = async move {
            let mut rb = http.post(url).json(&body);
            for (k, v) in &headers {
                let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) else {
                    return Err(Error::Provider(format!("invalid header {k}")));
                };
                rb = rb.header(name, val);
            }
            if let Some(k) = key {
                let mut v = HeaderValue::from_str(&format!("Bearer {}", k.expose()))
                    .map_err(|_| Error::Provider("API key has invalid characters".into()))?;
                v.set_sensitive(true);
                rb = rb.header(AUTHORIZATION, v);
            }
            let resp = rb.send().await?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(Error::Http {
                    status: status.as_u16(),
                    body: text.chars().take(1000).collect(),
                });
            }
            Ok(events_from_bytes(resp.bytes_stream()))
        };
        stream::once(send).try_flatten().boxed()
    }
}

/// Turn a raw HTTP byte stream into chat events. Exposed for tests.
pub fn events_from_bytes<S, B, E>(bytes: S) -> BoxStream<'static, Result<ChatEvent>>
where
    S: Stream<Item = std::result::Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    type Es<S> = Pin<Box<eventsource_stream::EventStream<S>>>;
    struct State<S: Stream + Send + 'static> {
        es: Es<S>,
        acc: Accumulator,
        pending: VecDeque<ChatEvent>,
        finished: bool,
    }
    let state = State {
        es: Box::pin(bytes.eventsource()),
        acc: Accumulator::default(),
        pending: VecDeque::new(),
        finished: false,
    };
    stream::unfold(state, |mut st| async move {
        loop {
            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok(ev), st));
            }
            if st.finished {
                return None;
            }
            match st.es.next().await {
                Some(Ok(ev)) => {
                    let data = ev.data.trim();
                    if data.is_empty() {
                        continue;
                    }
                    if data == "[DONE]" {
                        st.finished = true;
                        st.pending.extend(st.acc.finish());
                        continue;
                    }
                    match st.acc.feed(data) {
                        Ok(evs) => st.pending.extend(evs),
                        Err(e) => {
                            st.finished = true;
                            return Some((Err(e), st));
                        }
                    }
                }
                Some(Err(e)) => {
                    st.finished = true;
                    return Some((Err(Error::Stream(e.to_string())), st));
                }
                None => {
                    st.finished = true;
                    if st.acc.saw_end() {
                        st.pending.extend(st.acc.finish());
                    } else {
                        return Some((
                            Err(Error::Stream("stream ended before completion".into())),
                            st,
                        ));
                    }
                }
            }
        }
    })
    .boxed()
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

/// Accumulates streamed deltas into final events.
#[derive(Default)]
pub struct Accumulator {
    reasoning: String,
    tools: BTreeMap<usize, PartialCall>,
    usage: Option<Usage>,
    finish: Option<FinishReason>,
}

impl Accumulator {
    pub fn saw_end(&self) -> bool {
        self.finish.is_some() || self.usage.is_some()
    }

    /// Feed one SSE `data:` payload; returns delta events to emit immediately.
    pub fn feed(&mut self, data: &str) -> Result<Vec<ChatEvent>> {
        let v: Value = serde_json::from_str(data)?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(Error::Provider(msg.chars().take(1000).collect()));
        }
        let mut out = Vec::new();
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(parse_usage(u));
        }
        let Some(choices) = v.get("choices").and_then(Value::as_array) else {
            return Ok(out);
        };
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
                let reasoning = ["reasoning_content", "reasoning"]
                    .iter()
                    .find_map(|k| delta.get(*k).and_then(Value::as_str))
                    .filter(|s| !s.is_empty());
                if let Some(r) = reasoning {
                    self.reasoning.push_str(r);
                    out.push(ChatEvent::ReasoningDelta(r.to_string()));
                }
                if let Some(t) = delta
                    .get("content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(ChatEvent::TextDelta(t.to_string()));
                }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in calls {
                        self.feed_tool_call(tc);
                    }
                }
            }
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish = Some(match fr {
                    "stop" => FinishReason::Stop,
                    "length" => FinishReason::Length,
                    "tool_calls" | "function_call" => FinishReason::ToolCalls,
                    "content_filter" => FinishReason::ContentFilter,
                    other => FinishReason::Other(other.to_string()),
                });
            }
        }
        Ok(out)
    }

    fn feed_tool_call(&mut self, tc: &Value) {
        let id = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty());
        let idx = match tc.get("index").and_then(Value::as_u64) {
            Some(i) => i as usize,
            // Some providers omit the index: a new id starts a new call.
            None if id.is_some() => self.tools.len(),
            None => self.tools.len().saturating_sub(1),
        };
        let slot = self.tools.entry(idx).or_default();
        if let Some(id) = id {
            slot.id = id.to_string();
        }
        if let Some(f) = tc.get("function") {
            if let Some(n) = f.get("name").and_then(Value::as_str) {
                slot.name.push_str(n);
            }
            if let Some(a) = f.get("arguments").and_then(Value::as_str) {
                slot.args.push_str(a);
            }
        }
    }

    /// Final events: completed tool calls, then `Done`.
    pub fn finish(&mut self) -> Vec<ChatEvent> {
        let mut out = Vec::new();
        for (_, c) in std::mem::take(&mut self.tools) {
            let args = if c.args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&c.args).unwrap_or(Value::String(c.args))
            };
            out.push(ChatEvent::ToolCall {
                id: c.id,
                name: c.name,
                args,
            });
        }
        let reasoning = std::mem::take(&mut self.reasoning);
        out.push(ChatEvent::Done {
            usage: self.usage.take().unwrap_or_default(),
            raw_reasoning: (!reasoning.is_empty()).then_some(Value::String(reasoning)),
            finish: self.finish.take().unwrap_or(FinishReason::Stop),
        });
        out
    }
}

fn parse_usage(u: &Value) -> Usage {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        prompt_tokens: n("prompt_tokens"),
        completion_tokens: n("completion_tokens"),
        total_tokens: n("total_tokens"),
        reasoning_tokens: u
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64),
        opencode: u.get("opencode").filter(|o| !o.is_null()).cloned(),
        raw: Some(u.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    async fn run(chunks: &[&str]) -> Vec<Result<ChatEvent>> {
        let s = stream::iter(
            chunks
                .iter()
                .map(|c| Ok::<_, Infallible>(c.as_bytes().to_vec()))
                .collect::<Vec<_>>(),
        );
        events_from_bytes(s).collect().await
    }

    fn ok(v: Vec<Result<ChatEvent>>) -> Vec<ChatEvent> {
        v.into_iter().map(|e| e.unwrap()).collect()
    }

    #[tokio::test]
    async fn comments_blank_lines_and_done() {
        let evs = ok(run(&[
            "\n\n: keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n",
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"po\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ng\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7,\"total_tokens\":12,\"completion_tokens_details\":{\"reasoning_tokens\":3},\"opencode\":{\"cost\":0.1}}}\n\n",
            "data: [DONE]\n\n",
        ])
        .await);
        assert_eq!(evs[0], ChatEvent::ReasoningDelta("hm".into()));
        assert_eq!(evs[1], ChatEvent::TextDelta("po".into()));
        assert_eq!(evs[2], ChatEvent::TextDelta("ng".into()));
        let ChatEvent::Done {
            usage,
            raw_reasoning,
            finish,
        } = &evs[3]
        else {
            panic!("{evs:?}")
        };
        assert_eq!(evs.len(), 4);
        assert_eq!(usage.reasoning_tokens, Some(3));
        assert_eq!(usage.total_tokens, 12);
        assert_eq!(usage.opencode.as_ref().unwrap()["cost"], 0.1);
        assert_eq!(raw_reasoning, &Some(Value::String("hm".into())));
        assert_eq!(*finish, FinishReason::Stop);
    }

    #[tokio::test]
    async fn split_chunks_mid_line() {
        let evs = ok(run(&[
            "data: {\"choices\":[{\"del",
            "ta\":{\"content\":\"hel",
            "lo\"}}]}\n",
            "\ndata: [DO",
            "NE]\n\n",
        ])
        .await);
        assert_eq!(evs[0], ChatEvent::TextDelta("hello".into()));
        assert!(matches!(evs[1], ChatEvent::Done { .. }));
    }

    #[tokio::test]
    async fn tool_call_fragments_accumulate_by_index() {
        let evs = ok(run(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"search\",\"arguments\":\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"c2\",\"function\":{\"name\":\"get\",\"arguments\":\"{\\\"id\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"rust\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"\\\":7}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ])
        .await);
        assert_eq!(
            evs[0],
            ChatEvent::ToolCall {
                id: "c1".into(),
                name: "search".into(),
                args: json!({"q": "rust"})
            }
        );
        assert_eq!(
            evs[1],
            ChatEvent::ToolCall {
                id: "c2".into(),
                name: "get".into(),
                args: json!({"id": 7})
            }
        );
        let ChatEvent::Done { finish, .. } = &evs[2] else {
            panic!()
        };
        assert_eq!(*finish, FinishReason::ToolCalls);
    }

    #[tokio::test]
    async fn empty_tool_args_become_empty_object() {
        let evs = ok(run(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"ping\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ])
        .await);
        assert_eq!(
            evs[0],
            ChatEvent::ToolCall {
                id: "c".into(),
                name: "ping".into(),
                args: json!({})
            }
        );
    }

    #[tokio::test]
    async fn usage_only_trailing_chunk_with_empty_choices() {
        let evs = ok(run(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"},\"finish_reason\":\"length\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2,\"total_tokens\":3}}\n\n",
            "data: [DONE]\n\n",
        ])
        .await);
        let ChatEvent::Done { usage, finish, .. } = evs.last().unwrap() else {
            panic!()
        };
        assert_eq!(usage.completion_tokens, 2);
        assert_eq!(*finish, FinishReason::Length);
    }

    #[tokio::test]
    async fn error_object_and_truncated_stream() {
        let r = run(&["data: {\"error\":{\"message\":\"boom\"}}\n\n"]).await;
        assert!(matches!(&r[0], Err(Error::Provider(m)) if m == "boom"));
        let r = run(&["data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n"]).await;
        assert!(matches!(r.last().unwrap(), Err(Error::Stream(_))));
    }

    #[test]
    fn body_has_no_sampling_params_and_passes_reasoning_back() {
        let req = ChatRequest::new(vec![
            Message::System("s".into()),
            Message::User("u".into()),
            Message::Assistant {
                text: None,
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "f".into(),
                    args: json!({"a": 1}),
                }],
                reasoning: Some(Value::String("thinking...".into())),
            },
            Message::Tool {
                tool_call_id: "c1".into(),
                content: "ok".into(),
            },
        ])
        .with_tools(vec![ToolDef {
            name: "f".into(),
            description: "d".into(),
            parameters: json!({"type":"object","properties":{}}),
        }]);
        let b = build_body("m", &req);
        let text = b.to_string();
        assert!(!text.contains("temperature"));
        assert!(!text.contains("top_p"));
        assert_eq!(b["max_tokens"], 8192);
        assert_eq!(b["stream"], true);
        assert_eq!(b["tools"][0]["type"], "function");
        assert_eq!(b["tools"][0]["function"]["name"], "f");
        let a = &b["messages"][2];
        assert_eq!(a["reasoning_content"], "thinking...");
        assert_eq!(a["tool_calls"][0]["function"]["arguments"], "{\"a\":1}");
        assert_eq!(b["messages"][3]["role"], "tool");
        assert_eq!(b["messages"][3]["tool_call_id"], "c1");
    }

    #[test]
    fn non_string_reasoning_is_verbatim() {
        let blocks = json!([{"type":"thinking","thinking":"x","signature":"s"}]);
        let req = ChatRequest::new(vec![Message::Assistant {
            text: Some("hi".into()),
            tool_calls: vec![],
            reasoning: Some(blocks.clone()),
        }]);
        let b = build_body("m", &req);
        assert_eq!(b["messages"][0]["reasoning_content"], blocks);
        assert!(b.get("tools").is_none());
        let none = build_body(
            "m",
            &ChatRequest::new(vec![Message::Assistant {
                text: Some("hi".into()),
                tool_calls: vec![],
                reasoning: None,
            }]),
        );
        assert!(none["messages"][0].get("reasoning_content").is_none());
    }

    #[test]
    fn user_images_become_data_url_parts() {
        let dir = std::env::temp_dir().join(format!("paperca-llm-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        std::fs::write(&file, [1u8, 2, 3]).unwrap();
        let req = ChatRequest::new(vec![Message::UserImages {
            text: "这是什么".into(),
            images: vec![
                ImageRef { path: file.to_string_lossy().into(), mime: "image/png".into() },
                ImageRef { path: dir.join("gone.png").to_string_lossy().into(), mime: "image/png".into() },
            ],
        }]);
        let b = build_body("m", &req);
        let c = &b["messages"][0]["content"];
        assert_eq!(b["messages"][0]["role"], "user");
        assert_eq!(c[0], json!({"type": "text", "text": "这是什么"}));
        assert_eq!(c[1]["type"], "image_url");
        assert_eq!(c[1]["image_url"]["url"], "data:image/png;base64,AQID");
        assert_eq!(c[2]["type"], "text", "a missing file is a note, not a failure");
        let _ = std::fs::remove_dir_all(dir);
    }
}
