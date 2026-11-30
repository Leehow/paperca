//! The host side against a stand-in relay on localhost: hello, ready, a request with channel
//! messages and its response, an app event, and a new room after `expired`.

use futures::{SinkExt, StreamExt};
use paperca_remote::{Events, Handler, Phase, Remote};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

struct Echo;

impl Handler for Echo {
    fn call(&self, cmd: String, args: Value, out: Events) -> futures::future::BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move {
            match cmd.as_str() {
                "echo" => {
                    out.channel(json!({ "step": 1 }));
                    out.channel(json!({ "step": 2 }));
                    Ok(json!({ "got": args }))
                }
                _ => Err(format!("no {cmd}")),
            }
        })
    }
}

async fn next_json<S>(ws: &mut S) -> Value
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("frame in time").unwrap().unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] != "ping" {
                return v;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn talks_host_api_v2_with_a_relay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let dir = std::env::temp_dir().join(format!("paperca-remote-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let remote = Remote::new(dir.clone(), tokio::runtime::Handle::current(), Arc::new(Echo), |_| {});
    let st = remote.enable(&origin).unwrap();
    assert!(st.enabled);
    let first_link = st.pair_url.clone().unwrap();

    let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();

    let hello = next_json(&mut ws).await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["v"], 2);
    let secret = first_link.split('#').nth(1).unwrap();
    assert_eq!(hello["pairSecretHash"], paperca_remote::identity::sha256_hex(secret));
    assert!(!hello.to_string().contains(secret), "the secret itself never goes to the relay");

    ws.send(Message::text(json!({ "v": 2, "type": "ready", "hostEpoch": 1, "browserAttached": false }).to_string())).await.unwrap();
    ws.send(Message::text(json!({ "protocolVersion": 2, "type": "request", "id": "r1", "cmd": "echo", "args": { "a": 1 } }).to_string())).await.unwrap();

    let mut frames = vec![];
    for _ in 0..3 {
        frames.push(next_json(&mut ws).await);
    }
    assert_eq!(frames[0], json!({ "protocolVersion": 2, "type": "event", "call": "r1", "payload": { "step": 1 } }));
    assert_eq!(frames[1]["payload"]["step"], 2);
    assert_eq!(frames[2], json!({ "protocolVersion": 2, "type": "response", "id": "r1", "ok": true, "result": { "got": { "a": 1 } } }));
    assert_eq!(remote.status().phase, Phase::Ready);

    ws.send(Message::text(json!({ "protocolVersion": 2, "type": "request", "id": "r2", "cmd": "nope", "args": {} }).to_string())).await.unwrap();
    let refused = next_json(&mut ws).await;
    assert_eq!((refused["id"].as_str(), refused["ok"].as_bool()), (Some("r2"), Some(false)));

    remote.emit("library-changed", Value::Null);
    let ev = next_json(&mut ws).await;
    assert_eq!(ev, json!({ "protocolVersion": 2, "type": "event", "event": "library-changed", "payload": null }));

    ws.send(Message::text(json!({ "v": 2, "type": "paired", "hostEpoch": 1, "generation": 1 }).to_string())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(remote.status().phase, Phase::Paired);

    // The relay retired the room: the app comes back at once with a new one (a new link).
    ws.send(Message::text(json!({ "v": 2, "type": "expired" }).to_string())).await.unwrap();
    let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut ws2 = tokio_tungstenite::accept_async(tcp).await.unwrap();
    let hello2 = next_json(&mut ws2).await;
    assert_ne!(hello2["roomID"], hello["roomID"]);
    assert_ne!(remote.status().pair_url.unwrap(), first_link);

    let st = remote.disable().unwrap();
    assert!(!st.enabled);
    assert_eq!(st.phase, Phase::Off);
    std::fs::remove_dir_all(&dir).unwrap();
}
