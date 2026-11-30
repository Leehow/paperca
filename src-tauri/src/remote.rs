//! Remote use from a browser (crates/remote, docs/remote.md): which commands a paired
//! browser may run, the app events it hears, and PDF bytes in pieces.
//!
//! The allow-list is [`dispatch`]: a command not named there cannot be called remotely. Left
//! out on purpose: native dialogs and Finder (`pick_*`, `open_*`, `reveal_path`), the built-in
//! browser (child webviews of this window), anything that writes keys, changes where the
//! library lives, installs or updates tools, or downloads iCloud files, and the window state
//! (the browser keeps its own).

use crate::commands::{self, ChatMsg};
use paperca_agent::{Agent, AgentEvent};
use paperca_core::Core;
use paperca_remote::{Events, Handler, Remote, Status};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Listener, Manager, State};

/// The relay the settings page offers first.

/// The largest PDF piece one request returns (base64 makes it a third larger on the wire).
const MAX_CHUNK: u64 = 4 * 1024 * 1024;

/// App events the browser hears. Progress events come at most every [`PROGRESS_EVERY`] (the
/// latest one), so a scan cannot flood the relay's frame budget.
const EVENTS: &[&str] = &["library-changed", "open-paper", "icloud-finished", "figures-changed"];
const PROGRESS: &[&str] = &["pipeline-progress", "icloud-progress"];
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

struct AppHandler(AppHandle);

impl Handler for AppHandler {
    fn call(&self, cmd: String, args: Value, out: Events) -> futures::future::BoxFuture<'static, Result<Value, String>> {
        let app = self.0.clone();
        Box::pin(async move { dispatch(app, &cmd, args, out).await })
    }
}

/// One argument by the name the UI sends it under (`ui/src/api.ts`); absent = `null`.
fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| format!("参数 {key}：{e}"))
}

fn ok<T: Serialize>(r: Result<T, String>) -> Result<Value, String> {
    r.and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
}

/// A Tauri channel whose messages go to the browser as events of this request.
fn channel<T: Serialize>(out: &Events) -> Channel<T> {
    let out = out.clone();
    Channel::new(move |body| {
        if let InvokeResponseBody::Json(s) = body {
            out.channel(serde_json::from_str(&s).unwrap_or(Value::Null));
        }
        Ok(())
    })
}

async fn dispatch(app: AppHandle, cmd: &str, x: Value, out: Events) -> Result<Value, String> {
    let core: State<'_, Arc<Core>> = app.state();
    let agent: State<'_, Arc<Agent>> = app.state();
    match cmd {
        // settings that read, test or pick models (no key is written or returned)
        "get_onboarding_state" => ok(commands::get_onboarding_state(core)),
        "list_providers" => ok(Ok(commands::list_providers(core))),
        "search_keys_saved" => ok(Ok(commands::search_keys_saved(core))),
        "probe_search_source" => ok(commands::probe_search_source(core, arg(&x, "id")?).await),
        "search_online" => ok(commands::search_online(core, arg(&x, "query")?, arg(&x, "limit")?).await),
        "list_models" => ok(commands::list_models(core, arg(&x, "providerId")?).await),
        "test_connection" => ok(commands::test_connection(core, arg(&x, "providerId")?, arg(&x, "model")?).await),
        "set_model_role" => ok(commands::set_model_role(core, arg(&x, "role")?, arg(&x, "providerId")?, arg(&x, "model")?)),

        "chat_once" => ok(commands::chat_once(core, arg(&x, "prompt")?, channel::<ChatMsg>(&out)).await),
        "ocr_region" => ok(commands::ocr_region(core, arg(&x, "sha256")?, arg(&x, "page")?, arg(&x, "region")?).await),
        "translate_box" => ok(commands::translate_box(
            core,
            arg(&x, "sha256")?,
            arg(&x, "page")?,
            arg(&x, "region")?,
            arg(&x, "text")?,
            channel::<ChatMsg>(&out),
        )
        .await),
        "list_translations" => ok(commands::list_translations(core, arg(&x, "sha256")?)),
        "delete_translation" => ok(commands::delete_translation(core, arg(&x, "id")?)),

        // the library
        "library_stats" => ok(commands::library_stats(core).await),
        "start_scan" => ok(commands::start_scan(app.clone(), core)),
        "cancel_scan" => ok(commands::cancel_scan(core)),
        "list_works" => ok(commands::list_works(core, arg(&x, "offset")?, arg(&x, "limit")?, arg(&x, "sort")?, arg(&x, "books_only")?).await),
        "search_works" => ok(commands::search_works(
            core,
            arg(&x, "text")?,
            arg(&x, "year_from")?,
            arg(&x, "year_to")?,
            arg(&x, "offset")?,
            arg(&x, "limit")?,
        )
        .await),
        "find_papers" => ok(commands::find_papers(core, arg(&x, "text")?, arg(&x, "limit")?).await),
        "find_quick" => ok(commands::find_quick(core, arg(&x, "text")?, arg(&x, "limit")?).await),
        "similar_works" => ok(commands::similar_works(core, arg(&x, "id")?, arg(&x, "limit")?)),
        "find_by_image" => ok(commands::find_by_image(core, arg(&x, "data")?, arg(&x, "limit")?).await),
        "work_fields" => ok(commands::work_fields(core)),
        "set_work_field" => ok(commands::set_work_field(app.clone(), core, arg(&x, "work_id")?, arg(&x, "discipline")?, arg(&x, "subfield")?)),
        "field_choices" => ok(commands::field_choices(core)),
        "dismiss_work" => ok(commands::dismiss_work(app.clone(), core, arg(&x, "work_id")?)),
        "graph_topics" => ok(commands::graph_topics(core)),
        "graph_topic" => ok(commands::graph_topic(core, arg(&x, "id")?)),
        "graph_neighborhood" => ok(commands::graph_neighborhood(core, arg(&x, "id")?, arg(&x, "hops")?)),
        "work_graph" => ok(commands::work_graph(core, arg(&x, "id")?)),
        "graph_concepts" => ok(commands::graph_concepts(core, arg(&x, "limit")?)),
        "concept_works" => ok(commands::concept_works(core, arg(&x, "id")?)),
        "get_work" => ok(commands::get_work(core, arg(&x, "id")?).await),
        "list_unresolved" => ok(commands::list_unresolved(core, arg(&x, "offset")?, arg(&x, "limit")?, arg(&x, "group")?).await),
        "set_file_verdict" => ok(commands::set_file_verdict(app.clone(), core, arg(&x, "sha256")?, arg(&x, "verdict")?)),
        "clear_file_verdict" => ok(commands::clear_file_verdict(app.clone(), core, arg(&x, "sha256")?)),
        "file_state" => ok(commands::file_state(core, arg(&x, "sha256")?)),
        "list_duplicates" => ok(commands::list_duplicates(core).await),
        "figure_overview" => ok(commands::figure_overview(core).await),
        "figure_image" => ok(commands::figure_image(core, arg(&x, "sha256")?, arg(&x, "n")?, arg(&x, "small")?).await),
        "paper_chunk" => paper_chunk(&core, arg(&x, "sha256")?, arg(&x, "offset")?, arg(&x, "len")?).await,

        // the Downloads organizer (every move can be undone)
        "organize_plan" => ok(commands::organize_plan(core).await),
        "organize_apply" => ok(commands::organize_apply(core, arg(&x, "paths")?).await),
        "organize_undo" => ok(commands::organize_undo(core, arg(&x, "move_id")?).await),
        "organize_recent" => ok(commands::organize_recent(core).await),
        "organize_set_folder" => ok(commands::organize_set_folder(core, arg(&x, "path")?, arg(&x, "choice")?)),
        "set_organize_settings" => ok(commands::set_organize_settings(core, arg(&x, "mode")?, arg(&x, "interval_minutes")?)),
        "list_icloud_pdfs" => ok(commands::list_icloud_pdfs(core).await),
        "cancel_icloud" => ok(commands::cancel_icloud(core)),

        // the assistant (Codex / Grok run read-only, as they do locally)
        "agent_send" => ok(commands::agent_send(
            agent,
            arg(&x, "session_id")?,
            arg(&x, "text")?,
            arg(&x, "context")?,
            arg(&x, "backend")?,
            arg(&x, "images")?,
            channel::<AgentEvent>(&out),
        )
        .await),
        "agent_cancel" => ok(commands::agent_cancel(agent, arg(&x, "session_id")?)),
        "agent_reset" => ok(commands::agent_reset(agent, arg(&x, "session_id")?)),
        "agent_sessions" => ok(commands::agent_sessions(agent, arg(&x, "limit")?)),
        "agent_history" => ok(commands::agent_history(agent, arg(&x, "session_id")?).await),
        "agent_image" => ok(commands::agent_image(agent, arg(&x, "name")?)),
        "agent_delete" => ok(commands::agent_delete(agent, arg(&x, "session_id")?)),
        "agent_delete_turn" => ok(commands::agent_delete_turn(agent, arg(&x, "session_id")?, arg(&x, "turn")?).await),
        "agent_backends" => ok(commands::agent_backends()),
        "agent_model" => ok(commands::agent_model(agent, arg(&x, "backend")?)),
        "set_agent_model" => ok(commands::set_agent_model(agent, arg(&x, "backend")?, arg(&x, "model")?, arg(&x, "effort")?)),
        "cli_info" => ok(Ok(commands::cli_info().await)),
        "cli_latest" => ok(commands::cli_latest(arg(&x, "backend")?, arg(&x, "version")?).await),
        "cli_models" => ok(commands::cli_models(arg(&x, "backend")?).await),

        _ => Err(format!("远程不能用这个功能（{cmd}），请在 Mac 上操作")),
    }
}

/// `len` bytes of a library PDF from `offset`, base64, with the file's size. Errors `denied`
/// (macOS privacy settings) and `missing` match the reader's local messages.
async fn paper_chunk(core: &Core, sha: String, offset: u64, len: u64) -> Result<Value, String> {
    use base64::Engine;
    use std::io::{Read, Seek, SeekFrom};
    let sha = sha.to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("missing".into());
    }
    let path = core.library().blob_path(&sha).map_err(|e| e.to_string())?.ok_or("missing")?;
    tokio::task::spawn_blocking(move || {
        let mut f = std::fs::File::open(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied { "denied".to_string() } else { "missing".to_string() }
        })?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        let mut buf = Vec::new();
        if offset < size {
            f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
            f.take(len.min(MAX_CHUNK)).read_to_end(&mut buf).map_err(|e| e.to_string())?;
        }
        Ok(json!({ "size": size, "data": base64::engine::general_purpose::STANDARD.encode(&buf) }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Builds the service and forwards app events to it. Dials out when it was on at last exit.
pub fn install(app: &AppHandle, data_dir: std::path::PathBuf) -> Remote {
    let h = app.clone();
    let remote = Remote::new(
        data_dir,
        tauri::async_runtime::handle().inner().clone(),
        Arc::new(AppHandler(app.clone())),
        move |s: &Status| {
            awake::hold(s.enabled);
            let _ = h.emit("remote-status", s);
        },
    );
    for &name in EVENTS {
        let r = remote.clone();
        app.listen_any(name, move |e| {
            if r.connected() {
                r.emit(name, serde_json::from_str(e.payload()).unwrap_or(Value::Null));
            }
        });
    }
    let pending: Arc<Mutex<HashMap<&'static str, Value>>> = Arc::default();
    for &name in PROGRESS {
        let (r, p) = (remote.clone(), pending.clone());
        app.listen_any(name, move |e| {
            if r.connected() {
                p.lock().unwrap().insert(name, serde_json::from_str(e.payload()).unwrap_or(Value::Null));
            }
        });
    }
    let r = remote.clone();
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(PROGRESS_EVERY);
        loop {
            tick.tick().await;
            let due: Vec<_> = pending.lock().unwrap().drain().collect();
            for (name, payload) in due {
                r.emit(name, payload);
            }
        }
    });
    remote.resume();
    awake::hold(remote.status().enabled);
    remote
}

/// While remote access is on, macOS must not App Nap this process. With the window hidden or
/// on another Space, a napping app's timers and sockets are throttled: the relay saw answers
/// held back 10–20 s and then sent in a burst, and a phone opening the link sat at 「载入中」.
#[cfg(target_os = "macos")]
mod awake {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    use std::sync::Mutex;

    struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);
    // SAFETY: the activity token is an opaque object; beginActivity/endActivity may be called
    // from any thread.
    unsafe impl Send for Activity {}

    static HELD: Mutex<Option<Activity>> = Mutex::new(None);

    /// Start (or end) the "user initiated" activity; idle system sleep is still allowed.
    pub fn hold(on: bool) {
        let mut held = HELD.lock().unwrap();
        if on && held.is_none() {
            let reason = NSString::from_str("Paperca remote access");
            let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &reason);
            *held = Some(Activity(token));
        } else if !on && let Some(Activity(token)) = held.take() {
            // SAFETY: `token` came from beginActivityWithOptions on this process info.
            unsafe { NSProcessInfo::processInfo().endActivity(&token) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod awake {
    /// Only macOS naps background apps.
    pub fn hold(_on: bool) {}
}

// ---------------------------------------------------------------------------- settings page

#[tauri::command]
pub fn remote_status(remote: State<'_, Remote>) -> Status {
    remote.status()
}

#[tauri::command]
pub fn remote_default_relay() -> &'static str {
    ""
}

/// Switch on with this relay origin (`https://host`).
#[tauri::command]
pub fn remote_enable(remote: State<'_, Remote>, origin: String) -> Result<Status, String> {
    remote.enable(&origin)
}

#[tauri::command]
pub fn remote_disable(remote: State<'_, Remote>) -> Result<Status, String> {
    remote.disable()
}

/// A new link; browsers paired with the old one are cut off.
#[tauri::command]
pub fn remote_reset(remote: State<'_, Remote>) -> Result<Status, String> {
    remote.reset()
}
