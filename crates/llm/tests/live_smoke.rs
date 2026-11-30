//! Live smoke test against OpenCode Go (key from ~/Library/Application Support/paperca/.env). Run manually:
//! `cargo test --offline -p paperca-llm -- --ignored`

use futures::StreamExt;
use paperca_llm::*;
use serde_json::json;

async fn run_turn(
    client: &Client,
    key: &Secret,
    req: &ChatRequest,
) -> (String, Vec<ToolCall>, Option<serde_json::Value>, Usage) {
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut reasoning = None;
    let mut usage = Usage::default();
    let mut s = client.chat_stream("opencode-go", "deepseek-v4.1-flash", Some(key), req);
    while let Some(ev) = s.next().await {
        match ev.expect("stream event") {
            ChatEvent::TextDelta(t) => text.push_str(&t),
            ChatEvent::ReasoningDelta(_) => {}
            ChatEvent::ToolCall { id, name, args } => calls.push(ToolCall { id, name, args }),
            ChatEvent::Done { usage: u, raw_reasoning, .. } => {
                usage = u;
                reasoning = raw_reasoning;
            }
        }
    }
    (text, calls, reasoning, usage)
}

#[tokio::test]
#[ignore = "live network + key file"]
async fn opencode_go_tool_round_trip() {
    let key = SecretFile::default_location()
        .and_then(|f| f.get("opencode-go"))
        .expect("read key file")
        .expect("no OPENCODE_GO_API_KEY in the key file");
    let client = Client::new(Registry::bundled().unwrap());
    let tools = vec![ToolDef {
        name: "get_weather".into(),
        description: "Get the current weather for a city".into(),
        parameters: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}),
    }];
    let mut messages = vec![Message::User(
        "What's the weather in Paris? Use the get_weather tool.".into(),
    )];
    let req = ChatRequest::new(messages.clone()).with_tools(tools.clone());
    let (text, calls, reasoning, usage) = run_turn(&client, &key, &req).await;
    eprintln!("turn1: text={text:?} calls={calls:?} reasoning?={} usage={usage:?}", reasoning.is_some());
    assert_eq!(calls.len(), 1, "expected one tool call");
    assert_eq!(calls[0].name, "get_weather");

    messages.push(Message::Assistant {
        text: (!text.is_empty()).then_some(text),
        tool_calls: calls.clone(),
        reasoning,
    });
    messages.push(Message::Tool {
        tool_call_id: calls[0].id.clone(),
        content: "{\"temp_c\": 18, \"sky\": \"cloudy\"}".into(),
    });
    let req = ChatRequest::new(messages).with_tools(tools);
    let (text, calls, _r, usage) = run_turn(&client, &key, &req).await;
    eprintln!("turn2: text={text:?} calls={calls:?} usage={usage:?}");
    assert!(!text.trim().is_empty(), "second turn should produce text");
}
