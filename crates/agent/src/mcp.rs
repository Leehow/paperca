//! The library's tools as an MCP server over stdio (newline-delimited JSON-RPC 2.0), so other
//! agents — Codex, Grok Build — can search and read the library the way our own agent does.
//! The same tools ([`crate::tool_defs`], [`crate::run_tool`]); `open_paper` is handed to
//! the running app through `on_open`.
//!
//! Some agents (Grok) start their MCP servers inside their own sandbox, where the key file is
//! out of reach. So a call goes to the running app first ([`app_relay`] → [`relay_reply`] over
//! `paperca_core::bridge`), which runs the tool with its keys; only when the app is not running
//! does the server run the tool itself.

use crate::source::PaperSource;
use crate::tools::{ToolImage, ToolOutcome, run_tool, tool_defs};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// MCP protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Opens a paper in the app: `Err` with a reason when the app is not reachable.
pub type OnOpen = Arc<dyn Fn(i64, Option<u32>) -> Result<(), String> + Send + Sync>;

/// Runs a tool elsewhere (the running app); `None` when that is not reachable.
pub type Relay = Arc<dyn Fn(String, Value) -> BoxFuture<'static, Option<ToolOutcome>> + Send + Sync>;

/// Tool calls go to the app over its socket (opening a paper is then the app's own business).
pub fn app_relay(data_dir: PathBuf) -> Relay {
    Arc::new(move |name, args| {
        let dir = data_dir.clone();
        Box::pin(async move {
            let req = json!({ "tool": { "name": name, "args": args } });
            let r = tokio::task::spawn_blocking(move || paperca_core::bridge::request(&dir, &req)).await.ok()?.ok()?;
            let content = r["content"].as_str()?.to_string();
            let images = r["images"].as_array().map(|a| a.iter().filter_map(image_from_json).collect()).unwrap_or_default();
            Some(ToolOutcome { ok: r["ok"].as_bool().unwrap_or(false), content, summary: String::new(), open: None, images })
        })
    })
}

/// A picture over the app channel: its label, MIME type and base64 bytes.
fn image_json(i: &ToolImage) -> Value {
    json!({ "label": i.label, "mime": i.mime, "data": STANDARD.encode(&i.data) })
}

fn image_from_json(v: &Value) -> Option<ToolImage> {
    Some(ToolImage { label: v["label"].as_str()?.to_string(), mime: v["mime"].as_str()?.to_string(), data: STANDARD.decode(v["data"].as_str()?).ok()? })
}

/// The `result` of an MCP `tools/call`: the text, then an `image` content block per picture
/// (base64 and MIME type, as the MCP spec has it).
fn call_result(text: String, images: &[ToolImage], ok: bool) -> Value {
    let mut content = vec![json!({ "type": "text", "text": text })];
    content.extend(images.iter().map(|i| json!({ "type": "image", "data": STANDARD.encode(&i.data), "mimeType": i.mime })));
    json!({ "content": content, "isError": !ok })
}

/// The app's side of [`app_relay`]: runs `{"tool": {"name", "args"}}` (an open goes to
/// `on_open`); `None` for other requests.
pub async fn relay_reply(src: Arc<dyn PaperSource>, on_open: &OnOpen, req: &Value) -> Option<Value> {
    let t = req.get("tool")?;
    let name = t["name"].as_str().unwrap_or("");
    let args = t.get("args").cloned().unwrap_or_else(|| json!({}));
    let out = run_tool(src, name, &args).await;
    if let Some((paper, page)) = out.open {
        let _ = on_open(paper, page);
    }
    Some(json!({ "content": out.content, "ok": out.ok, "images": out.images.iter().map(image_json).collect::<Vec<_>>() }))
}

/// The JSON-RPC response to one request (`None` for notifications).
pub async fn handle(src: Arc<dyn PaperSource>, on_open: &OnOpen, relay: Option<&Relay>, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let version = VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "paperca", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Paperca：用户本地的论文库。用这些工具检索、按意思找、读原文页面，并在 Paperca 应用里打开论文。引用论文时写 [[paper:ID]] 或 [[paper:ID#pN]]。"
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": tool_defs().into_iter().map(|d| json!({
                "name": d.name, "description": d.description, "inputSchema": d.parameters
            })).collect::<Vec<_>>()
        })),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            let relayed = match relay {
                Some(r) => r(name.clone(), args.clone()).await,
                None => None,
            };
            let out = match relayed {
                Some(o) => o,
                None => run_tool(src, &name, &args).await,
            };
            let mut text = out.content;
            let mut ok = out.ok;
            let images = out.images;
            if let Some((paper, page)) = out.open
                && let Err(e) = on_open(paper, page)
            {
                text = format!("没能在 Paperca 里打开：{e}");
                ok = false;
            }
            Ok(call_result(text, &images, ok))
        }
        m if m.starts_with("notifications/") => return None,
        other => Err((-32601, format!("method not found: {other}"))),
    };
    let id = id?;
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    })
}

/// Serve stdin/stdout until stdin closes.
pub async fn serve_stdio(src: Arc<dyn PaperSource>, on_open: OnOpen, relay: Option<Relay>) -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(src.clone(), &on_open, relay.as_ref(), &msg).await,
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
        };
        if let Some(r) = reply {
            out.write_all(r.to_string().as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeLibrary;
    use std::sync::Mutex;

    #[tokio::test]
    async fn initialize_list_call_and_open() {
        let src: Arc<dyn PaperSource> = Arc::new(FakeLibrary::sample());
        let opened = Arc::new(Mutex::new(Vec::new()));
        let o2 = opened.clone();
        let on_open: OnOpen = Arc::new(move |p, page| {
            o2.lock().unwrap().push((p, page));
            Ok(())
        });
        let init = handle(src.clone(), &on_open, None, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}})).await.unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(handle(src.clone(), &on_open, None, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await.is_none());
        let list = handle(src.clone(), &on_open, None, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await.unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"semantic_search") && names.contains(&"read_pages"));
        assert!(list["result"]["tools"][0]["inputSchema"]["type"] == "object");
        let call = handle(src.clone(), &on_open, None, &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"open_paper","arguments":{"paper_id":1,"page":2}}})).await.unwrap();
        assert_eq!(call["result"]["isError"], false);
        assert_eq!(opened.lock().unwrap().as_slice(), &[(1, Some(2))]);
        let bad = handle(src, &on_open, None, &json!({"jsonrpc":"2.0","id":4,"method":"nope"})).await.unwrap();
        assert_eq!(bad["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn relayed_calls_use_the_relay_and_the_app_side_runs_tools() {
        let src: Arc<dyn PaperSource> = Arc::new(FakeLibrary::sample());
        let on_open: OnOpen = Arc::new(|_, _| Ok(()));
        let relay: Relay = Arc::new(|name, _| {
            Box::pin(async move { Some(ToolOutcome { ok: true, content: format!("relayed {name}"), summary: String::new(), open: None, images: Vec::new() }) })
        });
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_library","arguments":{"query":"cryo"}}});
        let r = handle(src.clone(), &on_open, Some(&relay), &call).await.unwrap();
        assert_eq!(r["result"]["content"][0]["text"], "relayed search_library");
        let down: Relay = Arc::new(|_, _| Box::pin(async { None }));
        let r = handle(src.clone(), &on_open, Some(&down), &call).await.unwrap();
        assert_ne!(r["result"]["content"][0]["text"], "relayed search_library", "falls back to running here");

        let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
        let o2 = opened.clone();
        let on_open: OnOpen = Arc::new(move |p, page| {
            o2.lock().unwrap().push((p, page));
            Ok(())
        });
        let reply = relay_reply(src.clone(), &on_open, &json!({"tool": {"name": "open_paper", "args": {"paper_id": 1}}})).await.unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(opened.lock().unwrap().as_slice(), &[(1, None)]);
        assert!(relay_reply(src, &on_open, &json!({"open_paper": {}})).await.is_none());
    }

    #[tokio::test]
    async fn page_pictures_are_image_content_blocks() {
        let src: Arc<dyn PaperSource> = Arc::new(FakeLibrary::sample());
        let on_open: OnOpen = Arc::new(|_, _| Ok(()));
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"view_pages","arguments":{"paper_id":1,"pages":[2,3]}}});
        let r = handle(src.clone(), &on_open, None, &call).await.unwrap();
        let content = r["result"]["content"].as_array().unwrap();
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["type"], "text");
        assert!(content[0]["text"].as_str().unwrap().contains("第 2、3 页"));
        for block in &content[1..] {
            assert_eq!(block["type"], "image");
            assert_eq!(block["mimeType"], "image/png");
            assert_eq!(STANDARD.decode(block["data"].as_str().unwrap()).unwrap(), crate::testing::FAKE_PNG);
        }
        let names: Vec<String> = handle(src.clone(), &on_open, None, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await.unwrap()["result"]["tools"]
            .as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"view_pages".to_string()));

        // Errors stay plain text.
        let bad = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"view_pages","arguments":{"paper_id":1,"pages":[99]}}});
        let r = handle(src.clone(), &on_open, None, &bad).await.unwrap();
        assert_eq!((r["result"]["isError"].clone(), r["result"]["content"].as_array().unwrap().len()), (json!(true), 1));

        // Through the app channel the pictures survive the trip as base64 in the reply.
        let reply = relay_reply(src, &on_open, &json!({"tool": {"name": "view_pages", "args": {"paper_id": 1, "pages": [4]}}})).await.unwrap();
        let back = image_from_json(&reply["images"][0]).unwrap();
        assert_eq!((back.label.as_str(), back.mime.as_str(), back.data.as_slice()), ("[paper:1] 第 4 页", "image/png", &crate::testing::FAKE_PNG[..]));
        let relay: Relay = Arc::new(move |_, _| {
            let images = vec![back.clone()];
            Box::pin(async move { Some(ToolOutcome { ok: true, content: "ok".into(), summary: String::new(), open: None, images }) })
        });
        let src: Arc<dyn PaperSource> = Arc::new(FakeLibrary::sample());
        let r = handle(src, &on_open, Some(&relay), &call).await.unwrap();
        assert_eq!(r["result"]["content"][1]["type"], "image");
    }
}
