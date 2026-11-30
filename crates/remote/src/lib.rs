//! Remote use of this Mac's Paperca from a browser, through a relay that speaks PipiUI's
//! Host API v2 (docs/remote.md). The app dials out to
//! `wss://<relay>/relay/host` and keeps that socket; nothing listens on this Mac. A browser that
//! opened the pair link (secret after `#`) holds a cookie and talks over the relay's `/ws`. The
//! relay forwards JSON frames unchanged: browser → app only `request`, app → browser only
//! `response` and `event`.
//!
//! Frames (business, `protocolVersion: 2`):
//! - request  `{type:"request", id, cmd, args}`
//! - response `{type:"response", id, ok:true, result}` | `{…, ok:false, error}`
//! - event    `{type:"event", event, payload}` (an app event) |
//!   `{type:"event", call, payload}` (a message on the channel of request `call`)
//!
//! What a request may do is the [`Handler`]'s business: it is the allow-list.

pub mod identity;

use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
pub use identity::Identity;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const PROTOCOL: u64 = 2;
/// App-level ping; the relay drops a peer it has not heard from for about a minute.
const PING_EVERY: Duration = Duration::from_secs(25);
/// No frame at all for this long: the socket is dead even if TCP has not noticed.
const SILENT_LIMIT: Duration = Duration::from_secs(70);
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// The relay refuses host frames over 32 MiB; stay well below.
pub const MAX_FRAME: usize = 24 * 1024 * 1024;

/// Runs one browser request. Return the JSON result or an error message for the browser.
pub trait Handler: Send + Sync + 'static {
    fn call(&self, cmd: String, args: Value, out: Events) -> BoxFuture<'static, Result<Value, String>>;
}

/// Frames to the browser on the current connection. Sends after the socket is gone are dropped.
#[derive(Clone)]
pub struct Events {
    tx: mpsc::UnboundedSender<String>,
    call: Option<String>,
}

impl Events {
    /// A message on the calling request's channel (`Channel` in the Tauri app).
    pub fn channel(&self, payload: Value) {
        if let Some(call) = &self.call {
            let _ = self.tx.send(json!({ "protocolVersion": PROTOCOL, "type": "event", "call": call, "payload": payload }).to_string());
        }
    }

    fn event(&self, name: &str, payload: Value) {
        let _ = self.tx.send(json!({ "protocolVersion": PROTOCOL, "type": "event", "event": name, "payload": payload }).to_string());
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Switched off.
    Off,
    /// Dialling or waiting to dial again.
    Connecting,
    /// In the room; no browser has paired on this connection.
    Ready,
    /// A browser is paired.
    Paired,
}

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    pub enabled: bool,
    pub phase: Phase,
    pub relay_origin: Option<String>,
    /// The link to open in a browser (holds the pair secret).
    pub pair_url: Option<String>,
    /// The last connection problem, while not in the room.
    pub error: Option<String>,
}

type OnStatus = Arc<dyn Fn(&Status) + Send + Sync>;

struct Inner {
    dir: PathBuf,
    rt: tokio::runtime::Handle,
    handler: Arc<dyn Handler>,
    on_status: OnStatus,
    id: Mutex<Option<Identity>>,
    phase: Mutex<(Phase, Option<String>)>,
    /// The running dial loop; aborted to stop or restart.
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The open connection's outgoing queue (app events go here).
    out: Mutex<Option<mpsc::UnboundedSender<String>>>,
}

#[derive(Clone)]
pub struct Remote(Arc<Inner>);

enum End {
    /// Lost or refused: dial again after a pause.
    Retry(String),
    /// The relay forgot or retired the room: make a new one (a new link).
    Renew,
    /// Another app holds this room (two copies running on one library): stop.
    Replaced,
}

impl Remote {
    /// `dir`: where `remote.json` lives (the data dir); `rt`: where the connection runs. Does
    /// not dial; see [`Remote::resume`].
    pub fn new(
        dir: PathBuf,
        rt: tokio::runtime::Handle,
        handler: Arc<dyn Handler>,
        on_status: impl Fn(&Status) + Send + Sync + 'static,
    ) -> Self {
        let id = identity::load(&dir);
        Remote(Arc::new(Inner {
            dir,
            rt,
            handler,
            on_status: Arc::new(on_status),
            id: Mutex::new(id),
            phase: Mutex::new((Phase::Off, None)),
            task: Mutex::new(None),
            out: Mutex::new(None),
        }))
    }

    pub fn status(&self) -> Status {
        let id = self.0.id.lock().unwrap().clone();
        let (phase, error) = self.0.phase.lock().unwrap().clone();
        let enabled = id.as_ref().is_some_and(|i| i.enabled);
        Status {
            enabled,
            phase,
            relay_origin: id.as_ref().map(|i| i.relay_origin.clone()),
            pair_url: id.as_ref().filter(|i| i.enabled).map(Identity::pair_url),
            error,
        }
    }

    /// At launch: dial out if it was on.
    pub fn resume(&self) {
        let on = self.0.id.lock().unwrap().as_ref().is_some_and(|i| i.enabled);
        if on {
            self.spawn();
        }
    }

    /// Switch on (with this relay; a different relay means a new room and link).
    pub fn enable(&self, relay_origin: &str) -> Result<Status, String> {
        let origin = identity::normalize_origin(relay_origin)?;
        let current = self.0.id.lock().unwrap().clone();
        let next = match current {
            Some(i) if i.relay_origin == origin => Identity { enabled: true, ..i },
            _ => Identity::new(origin, true),
        };
        self.store(next)?;
        self.spawn();
        Ok(self.status())
    }

    /// Switch off. The room stays on the relay for its offline lease (a day), so switching on
    /// again soon keeps the same link.
    pub fn disable(&self) -> Result<Status, String> {
        self.halt();
        let current = self.0.id.lock().unwrap().clone();
        if let Some(i) = current {
            self.store(Identity { enabled: false, ..i })?;
        }
        self.set_phase(Phase::Off, None);
        Ok(self.status())
    }

    /// A new room and link; the old link and every browser paired with it stop working.
    pub fn reset(&self) -> Result<Status, String> {
        let current = self.0.id.lock().unwrap().clone();
        let Some(old) = current else { return Ok(self.status()) };
        // Tell the relay to retire the old room (best effort; it also expires on its own).
        let out = self.0.out.lock().unwrap().clone();
        if let Some(tx) = out {
            let _ = tx.send(json!({ "v": 2, "type": "end" }).to_string());
        }
        let enabled = old.enabled;
        self.store(old.renewed())?;
        if enabled {
            // Let the `end` frame go out before the socket is dropped.
            let me = self.clone();
            self.0.rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                me.spawn();
            });
        }
        Ok(self.status())
    }

    /// An app event for the browser (dropped while no connection is open).
    pub fn emit(&self, name: &str, payload: Value) {
        let out = self.0.out.lock().unwrap().clone();
        if let Some(tx) = out {
            Events { tx, call: None }.event(name, payload);
        }
    }

    pub fn connected(&self) -> bool {
        self.0.out.lock().unwrap().is_some()
    }

    fn store(&self, id: Identity) -> Result<(), String> {
        identity::save(&self.0.dir, &id).map_err(|e| format!("写不了 {}：{e}", identity::FILE))?;
        *self.0.id.lock().unwrap() = Some(id);
        self.publish();
        Ok(())
    }

    fn set_phase(&self, phase: Phase, error: Option<String>) {
        *self.0.phase.lock().unwrap() = (phase, error);
        self.publish();
    }

    fn publish(&self) {
        (self.0.on_status)(&self.status());
    }

    fn halt(&self) {
        let task = self.0.task.lock().unwrap().take();
        if let Some(t) = task {
            t.abort();
        }
        *self.0.out.lock().unwrap() = None;
    }

    fn spawn(&self) {
        self.halt();
        let me = self.clone();
        *self.0.task.lock().unwrap() = Some(self.0.rt.spawn(async move { me.dial_loop().await }));
    }

    async fn dial_loop(self) {
        let mut attempt: u32 = 0;
        // Hellos the relay closed without a word: it no longer knows the room (expired while
        // this Mac was off, or retired). Two in a row → a new room.
        let mut silent_refusals = 0;
        loop {
            let current = self.0.id.lock().unwrap().clone();
            let Some(id) = current.filter(|i| i.enabled) else { return };
            let last_error = self.0.phase.lock().unwrap().1.clone();
            self.set_phase(Phase::Connecting, last_error);
            let end = self.session(&id).await;
            *self.0.out.lock().unwrap() = None;
            match end {
                Ok(()) => {}
                Err(End::Renew) => {
                    attempt = 0;
                    silent_refusals = 0;
                    if self.store(id.renewed()).is_err() {
                        self.set_phase(Phase::Off, Some("写不了 remote.json".into()));
                        return;
                    }
                    continue;
                }
                Err(End::Replaced) => {
                    self.set_phase(Phase::Off, Some("另一个 Paperca 接管了这个远程房间".into()));
                    return;
                }
                Err(End::Retry(e)) => {
                    if e == REFUSED {
                        silent_refusals += 1;
                        if silent_refusals >= 2 {
                            silent_refusals = 0;
                            attempt = 0;
                            if self.store(id.renewed()).is_ok() {
                                continue;
                            }
                        }
                    } else {
                        silent_refusals = 0;
                    }
                    eprintln!("remote: {e}");
                    self.set_phase(Phase::Connecting, Some(e));
                }
            }
            attempt = attempt.saturating_add(1);
            tokio::time::sleep(backoff(attempt)).await;
        }
    }

    /// One connection, until it ends. `Ok` = ended cleanly after being in the room.
    async fn session(&self, id: &Identity) -> Result<(), End> {
        let url = id.host_ws_url();
        let connector = if url.starts_with("wss://") { Some(tls().map_err(End::Retry)?) } else { None };
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(20),
            tokio_tungstenite::connect_async_tls_with_config(url.as_str(), None, true, connector),
        )
        .await
        .map_err(|_| End::Retry("连接中继超时".into()))?
        .map_err(|e| End::Retry(format!("连不上中继：{e}")))?;
        let (mut sink, mut stream) = ws.split();
        sink.send(Message::text(id.hello().to_string())).await.map_err(|e| End::Retry(e.to_string()))?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let mut in_room = false;
        let ready_by = tokio::time::Instant::now() + READY_TIMEOUT;
        let mut last_heard = tokio::time::Instant::now();
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            tokio::select! {
                frame = stream.next() => {
                    let Some(frame) = frame else {
                        return if in_room { Err(End::Retry("中继断开了".into())) } else { Err(End::Retry(REFUSED.into())) };
                    };
                    let text = match frame {
                        Ok(Message::Text(t)) => t.to_string(),
                        Ok(Message::Close(_)) => {
                            return if in_room { Err(End::Retry("中继断开了".into())) } else { Err(End::Retry(REFUSED.into())) };
                        }
                        Ok(_) => { last_heard = tokio::time::Instant::now(); continue; }
                        Err(e) => return Err(End::Retry(format!("中继连接出错：{e}"))),
                    };
                    last_heard = tokio::time::Instant::now();
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    if v.get("v").is_some() {
                        match v["type"].as_str().unwrap_or("") {
                            "ready" => {
                                in_room = true;
                                *self.0.out.lock().unwrap() = Some(tx.clone());
                                let paired = v["browserAttached"].as_bool().unwrap_or(false);
                                self.set_phase(if paired { Phase::Paired } else { Phase::Ready }, None);
                            }
                            "paired" => self.set_phase(Phase::Paired, None),
                            "expired" | "end" => return Err(End::Renew),
                            "replaced" => return Err(End::Replaced),
                            _ => {} // pong, error (e.g. host_offline echoes): nothing to do
                        }
                        continue;
                    }
                    if v["protocolVersion"].as_u64() == Some(PROTOCOL) && v["type"] == "request" && in_room {
                        self.answer(v, tx.clone());
                    }
                }
                Some(out) = rx.recv() => {
                    let msg = if out.len() > MAX_FRAME { too_big(&out) } else { out };
                    if let Err(e) = sink.send(Message::text(msg)).await {
                        return Err(End::Retry(format!("发不出去：{e}")));
                    }
                }
                _ = ping.tick() => {
                    if last_heard.elapsed() > SILENT_LIMIT {
                        return Err(End::Retry("中继很久没有回应".into()));
                    }
                    let _ = sink.send(Message::text(json!({ "v": 2, "type": "ping" }).to_string())).await;
                }
                _ = tokio::time::sleep_until(ready_by), if !in_room => {
                    return Err(End::Retry("中继没有接受这个房间".into()));
                }
            }
        }
    }

    fn answer(&self, req: Value, tx: mpsc::UnboundedSender<String>) {
        let Some(id) = req["id"].as_str().map(str::to_owned) else { return };
        let cmd = req["cmd"].as_str().unwrap_or("").to_owned();
        let args = req.get("args").cloned().unwrap_or(Value::Null);
        let fut = self.0.handler.call(cmd, args, Events { tx: tx.clone(), call: Some(id.clone()) });
        self.0.rt.spawn(async move {
            let frame = match fut.await {
                Ok(result) => json!({ "protocolVersion": PROTOCOL, "type": "response", "id": id, "ok": true, "result": result }),
                Err(error) => json!({ "protocolVersion": PROTOCOL, "type": "response", "id": id, "ok": false, "error": error }),
            };
            let _ = tx.send(frame.to_string());
        });
    }
}

/// The marker for "closed before the room was accepted, without a reason".
const REFUSED: &str = "中继拒绝了这个房间";

/// A response too large for the relay becomes an error response for the same request.
fn too_big(frame: &str) -> String {
    let v: Value = serde_json::from_str(frame).unwrap_or(Value::Null);
    match v["id"].as_str() {
        Some(id) if v["type"] == "response" => json!({
            "protocolVersion": PROTOCOL, "type": "response", "id": id, "ok": false,
            "error": format!("结果太大（{} MB），中继传不了", frame.len() / (1024 * 1024)),
        })
        .to_string(),
        // An oversized event is dropped (a placeholder that the browser ignores).
        _ => json!({ "protocolVersion": PROTOCOL, "type": "event", "event": "dropped", "payload": null }).to_string(),
    }
}

/// 1 s, 2 s, 4 s … up to 30 s, ±25 %.
fn backoff(attempt: u32) -> Duration {
    let base = (1000u64 << (attempt.clamp(1, 6) - 1)).min(30_000);
    let jitter = rand::random_range(0.75..1.25);
    Duration::from_millis((base as f64 * jitter) as u64)
}

/// TLS with the system's trust settings (the same verifier reqwest uses here).
fn tls() -> Result<tokio_tungstenite::Connector, String> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_platform_verifier()
        .map_err(|e| e.to_string())?
        .with_no_client_auth();
    Ok(tokio_tungstenite::Connector::Rustls(Arc::new(cfg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_to_half_a_minute() {
        assert!(backoff(1) <= Duration::from_millis(1250));
        assert!(backoff(20) >= Duration::from_millis(22_500) && backoff(20) <= Duration::from_millis(37_500));
    }

    #[test]
    fn an_oversized_response_turns_into_an_error_for_that_request() {
        let big = json!({ "protocolVersion": 2, "type": "response", "id": "r1", "ok": true, "result": "x".repeat(10) }).to_string();
        let v: Value = serde_json::from_str(&too_big(&big)).unwrap();
        assert_eq!(v["id"], "r1");
        assert_eq!(v["ok"], false);
    }
}
