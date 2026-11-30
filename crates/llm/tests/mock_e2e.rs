//! End-to-end against a hand-rolled mock HTTP server (no network).

use futures::StreamExt;
use paperca_llm::*;
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Captured {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Serves each connection once with the next canned response: (content-type, body pieces).
async fn mock(
    responses: Vec<(&'static str, Vec<String>)>,
) -> (String, Arc<Mutex<Vec<Captured>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        for (ctype, pieces) in responses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let (head_end, content_len) = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                buf.extend_from_slice(&tmp[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..p]).to_lowercase();
                    let cl = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map(|v| v.trim().parse::<usize>().unwrap())
                        .unwrap_or(0);
                    break (p + 4, cl);
                }
                assert!(n > 0, "eof before headers");
            };
            while buf.len() < head_end + content_len {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n]);
            }
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let mut lines = head.lines();
            let request_line = lines.next().unwrap().to_string();
            let headers = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            let body = String::from_utf8_lossy(&buf[head_end..head_end + content_len]).to_string();
            log2.lock().unwrap().push(Captured { request_line, headers, body });

            sock.write_all(
                format!("HTTP/1.1 200 OK\r\ncontent-type: {ctype}\r\nconnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
            for p in pieces {
                sock.write_all(p.as_bytes()).await.unwrap();
                sock.flush().await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
            sock.shutdown().await.ok();
        }
    });
    (format!("http://{addr}"), log)
}

fn client_for(base: &str, key_needed: bool) -> Client {
    let mut reg = Registry::bundled().unwrap();
    let mut p = Provider::custom_openai("mock", "Mock", format!("{base}/v1"), key_needed);
    p.headers.insert("User-Agent".into(), "paperca/{version}".into());
    p.headers.insert("x-opencode-session".into(), "{session_id}".into());
    reg.add(p);
    Client::new(reg).with_session_id("sess-123").with_app_version("9.9.9")
}

fn sse(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn streams_reasoning_tool_call_and_sends_headers() {
    let (base, log) = mock(vec![(
        "text/event-stream",
        sse(&[
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"k\\\":\"}}]}}]}\n\n",
            ": keep-alive\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":6,\"total_tokens\":10}}\n\n",
            "data: [DONE]\n\n",
        ]),
    )])
    .await;
    let client = client_for(&base, true);
    let key = Secret::new("sk-test-key");
    let req = ChatRequest::new(vec![Message::User("hi".into())]).with_tools(vec![ToolDef {
        name: "lookup".into(),
        description: "d".into(),
        parameters: json!({"type":"object"}),
    }]);
    let events: Vec<_> = client
        .chat_stream("mock", "m1", Some(&key), &req)
        .map(|e| e.unwrap())
        .collect()
        .await;
    assert_eq!(events[0], ChatEvent::ReasoningDelta("think".into()));
    assert_eq!(
        events[1],
        ChatEvent::ToolCall { id: "c1".into(), name: "lookup".into(), args: json!({"k": 1}) }
    );
    let ChatEvent::Done { usage, raw_reasoning, finish } = &events[2] else { panic!() };
    assert_eq!(usage.total_tokens, 10);
    assert_eq!(raw_reasoning, &Some(json!("think")));
    assert_eq!(*finish, FinishReason::ToolCalls);

    let c = log.lock().unwrap()[0].clone();
    assert!(c.request_line.starts_with("POST /v1/chat/completions"));
    assert_eq!(c.header("authorization"), Some("Bearer sk-test-key"));
    assert_eq!(c.header("user-agent"), Some("paperca/9.9.9"));
    assert_eq!(c.header("x-opencode-session"), Some("sess-123"));
    assert!(!c.body.contains("temperature"));
    let body: serde_json::Value = serde_json::from_str(&c.body).unwrap();
    assert_eq!(body["model"], "m1");
}

#[tokio::test]
async fn http_error_surfaces_without_key() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut b = [0u8; 8192];
        let _ = s.read(&mut b).await;
        let body = "{\"error\":\"bad reasoning_content\"}";
        s.write_all(
            format!("HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                .as_bytes(),
        )
        .await
        .unwrap();
    });
    let client = client_for(&format!("http://{addr}"), true);
    let key = Secret::new("sk-secret-zzz");
    let req = ChatRequest::new(vec![Message::User("x".into())]);
    let mut s = client.chat_stream("mock", "m", Some(&key), &req);
    let err = s.next().await.unwrap().unwrap_err();
    assert!(matches!(err, Error::Http { status: 400, .. }));
    assert!(!format!("{err:?}{err}").contains("secret-zzz"));
}

#[tokio::test]
async fn missing_key_and_unknown_provider() {
    let client = client_for("http://127.0.0.1:1", true);
    let req = ChatRequest::new(vec![Message::User("x".into())]);
    let e = client.chat_stream("mock", "m", None, &req).next().await.unwrap();
    assert!(matches!(e, Err(Error::MissingKey(_))));
    let e = client.chat_stream("nope", "m", None, &req).next().await.unwrap();
    assert!(matches!(e, Err(Error::UnknownProvider(_))));
}

#[tokio::test]
async fn list_models_and_test_connection() {
    let (base, log) = mock(vec![
        (
            "application/json",
            vec!["{\"data\":[{\"id\":\"m1\",\"context_length\":1000000},{\"id\":\"m2\"}]}".into()],
        ),
        (
            "text/event-stream",
            sse(&[
                "data: {\"choices\":[{\"delta\":{\"content\":\"pong\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            ]),
        ),
    ])
    .await;
    let client = client_for(&base, false);
    let models = client.list_models("mock", None).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].context_window, Some(1_000_000));
    let t = client.test_connection("mock", None, "m1").await.unwrap();
    assert!(t.got_text);
    assert_eq!(t.text, "pong");
    let log = log.lock().unwrap();
    assert!(log[0].request_line.starts_with("GET /v1/models"));
    assert!(log[0].header("authorization").is_none());
    let body: serde_json::Value = serde_json::from_str(&log[1].body).unwrap();
    assert_eq!(body["max_tokens"], 1024);
}

#[tokio::test]
async fn anthropic_only_provider_is_unsupported() {
    let mut reg = Registry::bundled().unwrap();
    reg.add(Provider {
        endpoints: vec![Endpoint {
            protocol: Protocol::AnthropicMessages,
            base_url: "http://x".into(),
        }],
        ..Provider::custom_openai("anth", "A", "", false)
    });
    let client = Client::new(reg);
    let req = ChatRequest::new(vec![]);
    let e = client.chat_stream("anth", "m", None, &req).next().await.unwrap();
    assert!(matches!(e, Err(Error::Unsupported(_))));
}

/// A user-added provider (`set_custom_providers`): `/models` and a chat go to its own base URL
/// with the Bearer key, and the request carries no sampling parameters.
#[tokio::test]
async fn user_added_provider_lists_models_and_tests_connection() {
    let (base, log) = mock(vec![
        ("application/json", vec!["{\"data\":[{\"id\":\"gw-1\"},{\"id\":\"gw-2\"}]}".into()]),
        (
            "text/event-stream",
            sse(&[
                "data: {\"choices\":[{\"delta\":{\"content\":\"pong\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            ]),
        ),
    ])
    .await;
    let client = Client::new(Registry::bundled().unwrap());
    client
        .set_custom_providers(vec![Provider::custom_openai("custom-0a1b2c3d", "我的网关", format!("{base}/v1"), true)])
        .unwrap();
    let key = Secret::new("sk-gw");
    let models = client.list_models("custom-0a1b2c3d", Some(&key)).await.unwrap();
    assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gw-1", "gw-2"]);
    assert!(matches!(client.list_models("custom-0a1b2c3d", None).await, Err(Error::MissingKey(_))));
    let t = client.test_connection("custom-0a1b2c3d", Some(&key), "gw-1").await.unwrap();
    assert!(t.got_text);
    let log = log.lock().unwrap();
    assert!(log[0].request_line.starts_with("GET /v1/models"));
    assert_eq!(log[0].header("authorization"), Some("Bearer sk-gw"));
    assert!(log[1].request_line.starts_with("POST /v1/chat/completions"));
    let body: serde_json::Value = serde_json::from_str(&log[1].body).unwrap();
    assert!(body.get("temperature").is_none() && body.get("top_p").is_none());
}

/// A provider with its own model list answers from it, with no request at all.
#[tokio::test]
async fn user_added_provider_with_a_model_list_does_not_ask_the_server() {
    let client = Client::new(Registry::bundled().unwrap());
    let mut p = Provider::custom_openai("custom-0a1b2c3d", "x", "http://127.0.0.1:1/v1", false);
    p.models = vec!["a".into(), "b".into()];
    client.set_custom_providers(vec![p]).unwrap();
    let models = client.list_models("custom-0a1b2c3d", None).await.unwrap();
    assert_eq!(models.len(), 2);
}
