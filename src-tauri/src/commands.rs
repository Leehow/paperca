//! Tauri commands: thin wrappers over `paperca-core`. Errors cross the IPC boundary as
//! plain strings; API keys are never returned or logged.

use paperca_core::{
    Core, CustomProviderInfo, CustomProviderInput, DownloadOptions, DupGroup, FileVerdict, IcloudListing, Library, LibraryStats, ModelEntry, OnboardingState, Page, ProviderInfo, RunOptions,
    SearchHit, TestResult, UnresolvedGroup, UnresolvedPdf, WorkDetail, WorkSort, WorkSummary, expand_tilde,
};
use paperca_agent::external::Backend;
use paperca_agent::images::ImagePayload;
use paperca_agent::{Agent, AgentContext, AgentEvent, Emit};
use paperca_llm::ChatEvent;
use paperca_store::{InboxMode, Role};
use serde::Serialize;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

type Svc<'a> = State<'a, Arc<Core>>;
type CmdResult<T> = Result<T, String>;

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[tauri::command]
pub fn get_onboarding_state(core: Svc<'_>) -> CmdResult<OnboardingState> {
    core.onboarding_state().map_err(s)
}

#[tauri::command]
pub fn list_providers(core: Svc<'_>) -> Vec<ProviderInfo> {
    core.providers()
}

/// Saves to the `.env` key file. Returns only whether a key now exists.
#[tauri::command]
pub fn save_api_key(core: Svc<'_>, provider_id: String, key: String) -> CmdResult<bool> {
    core.save_key(&provider_id, &key).map_err(s)
}

/// Removes a provider's or a search source's key from the `.env` file.
#[tauri::command]
pub fn delete_api_key(core: Svc<'_>, id: String) -> CmdResult<()> {
    core.delete_key(&id).map_err(s)
}

/// The literature search sources that have a saved key (never the keys).
#[tauri::command]
pub fn search_keys_saved(core: Svc<'_>) -> Vec<String> {
    core.saved_search_keys()
}

#[tauri::command]
pub fn save_search_key(core: Svc<'_>, id: String, key: String) -> CmdResult<()> {
    core.save_search_key(&id, &key).map_err(s)
}

/// One small search against that source with the saved keys: how many hits came back.
#[tauri::command]
pub async fn probe_search_source(core: Svc<'_>, id: String) -> CmdResult<usize> {
    core.library().probe_search_source(&id).await.map_err(s)
}

/// Search the scholarly literature online (the assistant's `search_online`), hits marked
/// with the library's work of the same DOI. Read-only; the UI calls it only on request.
#[tauri::command]
pub async fn search_online(core: Svc<'_>, query: String, limit: usize) -> CmdResult<paperca_core::online::OnlineResult> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Err("没有要检索的内容".into());
    }
    let q = paperca_core::online::LitQuery { query, limit: limit.clamp(1, 20), year_from: None, year_to: None };
    core.library().search_online(&q).await.map_err(s)
}

/// The user-added OpenAI-compatible providers (never their keys). Settings only: it is not
/// in the remote allow-list, nor are the commands below that write one.
#[tauri::command]
pub fn list_custom_providers(core: Svc<'_>) -> CmdResult<Vec<CustomProviderInfo>> {
    core.list_custom_providers().map_err(s)
}

/// Add (no `id`) or change a user-added provider; a non-blank `api_key` goes to the `.env` file.
#[tauri::command]
pub fn save_custom_provider(core: Svc<'_>, provider: CustomProviderInput) -> CmdResult<CustomProviderInfo> {
    core.save_custom_provider(provider).map_err(s)
}

/// Delete a user-added provider and its key; refused while a model role uses it.
#[tauri::command]
pub fn delete_custom_provider(core: Svc<'_>, id: String) -> CmdResult<()> {
    core.delete_custom_provider(&id).map_err(s)
}

/// `GET <base_url>/models` for the add / edit form, before saving. A blank `api_key` falls
/// back to the saved key of `id`.
#[tauri::command]
pub async fn fetch_custom_models(
    core: Svc<'_>,
    id: Option<String>,
    base_url: String,
    requires_key: bool,
    api_key: Option<String>,
) -> CmdResult<Vec<ModelEntry>> {
    core.fetch_custom_models(id.as_deref(), &base_url, requires_key, api_key.as_deref()).await.map_err(s)
}

/// A minimal chat round trip against the form's values, before saving.
#[tauri::command]
pub async fn probe_custom_provider(
    core: Svc<'_>,
    id: Option<String>,
    base_url: String,
    requires_key: bool,
    api_key: Option<String>,
    model: String,
) -> CmdResult<TestResult> {
    core.probe_custom_provider(id.as_deref(), &base_url, requires_key, api_key.as_deref(), &model).await.map_err(s)
}

#[tauri::command]
pub async fn list_models(core: Svc<'_>, provider_id: String) -> CmdResult<Vec<ModelEntry>> {
    core.list_models(&provider_id).await.map_err(s)
}

#[tauri::command]
pub async fn test_connection(
    core: Svc<'_>,
    provider_id: String,
    model: String,
) -> CmdResult<TestResult> {
    core.test_connection(&provider_id, &model, None)
        .await
        .map_err(s)
}

#[tauri::command]
pub fn set_model_role(
    core: Svc<'_>,
    role: Role,
    provider_id: String,
    model: String,
) -> CmdResult<()> {
    core.set_model_role(role, &provider_id, &model).map_err(s)
}

/// Native folder picker. `start` is an optional directory to open in (`~` allowed).
#[tauri::command]
pub async fn pick_folder(app: AppHandle, start: Option<String>) -> CmdResult<Option<String>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let mut dialog = app.dialog().file();
    if let Some(dir) = start.as_deref().map(expand_tilde).filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder(move |path| {
        let _ = tx.send(path);
    });
    match rx.await.map_err(s)? {
        Some(p) => Ok(Some(p.into_path().map_err(s)?.to_string_lossy().into_owned())),
        None => Ok(None),
    }
}

#[tauri::command]
pub fn set_library_settings(
    core: Svc<'_>,
    library_root: String,
    scan_roots: Vec<String>,
    inbox_mode: InboxMode,
    interval: u32,
) -> CmdResult<()> {
    core.set_library_settings(&library_root, &scan_roots, inbox_mode, interval)
        .map_err(s)
}

#[tauri::command]
pub fn complete_onboarding(core: Svc<'_>) -> CmdResult<()> {
    core.complete_onboarding().map_err(s)
}

#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatMsg {
    Text { text: String },
    Reasoning { text: String },
    Done { tokens_in: u64, tokens_out: u64 },
}

/// Streams one reply from the `agent` role model through `on_event`.
#[tauri::command]
pub async fn chat_once(
    core: Svc<'_>,
    prompt: String,
    on_event: Channel<ChatMsg>,
) -> CmdResult<()> {
    core.chat_with_role(Role::Agent, "chat_once", &prompt, |ev| {
        let msg = match ev {
            ChatEvent::TextDelta(t) => ChatMsg::Text { text: t.clone() },
            ChatEvent::ReasoningDelta(t) => ChatMsg::Reasoning { text: t.clone() },
            ChatEvent::Done { usage, .. } => ChatMsg::Done {
                tokens_in: usage.prompt_tokens,
                tokens_out: usage.completion_tokens,
            },
            ChatEvent::ToolCall { .. } => return,
        };
        let _ = on_event.send(msg);
    })
    .await
    .map_err(s)
}

/// 框选翻译 on a scan: the text in `region` ([left, top, right, bottom], fractions of the page).
#[tauri::command]
pub async fn ocr_region(core: Svc<'_>, sha256: String, page: u32, region: [f64; 4]) -> CmdResult<String> {
    core.ocr_region(&sha256, page, region).await.map_err(s)
}

#[derive(Serialize)]
pub struct TranslationBody {
    id: i64,
    page: i64,
    region: [f64; 4],
    source: String,
    text: String,
    model: Option<String>,
    at: i64,
}

impl From<paperca_store::TranslationRow> for TranslationBody {
    fn from(r: paperca_store::TranslationRow) -> Self {
        TranslationBody { id: r.id, page: r.page, region: r.region, source: r.source, text: r.text, model: r.model, at: r.at }
    }
}

/// Streams the Chinese translation of the box's `text` (`text` pieces), then keeps it with the
/// file and returns the saved row.
#[tauri::command]
pub async fn translate_box(
    core: Svc<'_>,
    sha256: String,
    page: u32,
    region: [f64; 4],
    text: String,
    on_event: Channel<ChatMsg>,
) -> CmdResult<TranslationBody> {
    let row = core
        .translate_box(&sha256, page, region, &text, |t| {
            let _ = on_event.send(ChatMsg::Text { text: t.to_string() });
        })
        .await
        .map_err(s)?;
    Ok(row.into())
}

#[tauri::command]
pub fn list_translations(core: Svc<'_>, sha256: String) -> CmdResult<Vec<TranslationBody>> {
    Ok(core.translations(&sha256).map_err(s)?.into_iter().map(Into::into).collect())
}

#[tauri::command]
pub fn delete_translation(core: Svc<'_>, id: i64) -> CmdResult<()> {
    core.delete_translation(id).map_err(s)
}

// ---------------------------------------------------------------------------- M1 library
// Contract: docs/m1-ipc.md. Events: `pipeline-progress` (Progress), `library-changed` (null).

#[tauri::command]
pub async fn library_stats(core: Svc<'_>) -> CmdResult<LibraryStats> {
    core.library().stats().map_err(s)
}

/// Sizes of the data directory's parts (settings → 存储). Not offered to remote browsers.
#[tauri::command]
pub async fn storage_usage(core: Svc<'_>) -> CmdResult<Vec<paperca_core::storage::StorageItem>> {
    let lib = core.library().clone();
    tauri::async_runtime::spawn_blocking(move || lib.storage_usage()).await.map_err(s)
}

/// Empty the web cache (pages and PDFs kept while browsing). The only thing the settings can
/// delete from the data directory; models, parsed text and backups are removed with the
/// user's say-so one by one (docs/SPACE.md §3). Not offered to remote browsers.
#[tauri::command]
pub async fn clear_web_cache(core: Svc<'_>) -> CmdResult<paperca_core::webpage::Evicted> {
    let lib = core.library().clone();
    tauri::async_runtime::spawn_blocking(move || lib.clear_web_cache()).await.map_err(s)?.map_err(s)
}

/// A paper was opened in the reader: store pictures cut from it, on a background thread
/// (nothing happens when they are already stored). Tells the window with `figures-changed`
/// when new ones appear. Not offered to remote browsers (it writes).
#[tauri::command]
pub fn extract_figures(app: AppHandle, core: Svc<'_>, sha256: String) -> CmdResult<()> {
    core.library().extract_figures_in_background(&sha256, move |sha| {
        let _ = app.emit("figures-changed", sha);
    });
    Ok(())
}

/// Every work that has stored pictures, with the list of them (small, read-only).
#[tauri::command]
pub async fn figure_overview(core: Svc<'_>) -> CmdResult<Vec<paperca_core::figures::WorkFigures>> {
    let lib = core.library().clone();
    tauri::async_runtime::spawn_blocking(move || lib.figure_overview()).await.map_err(s)?.map_err(s)
}

/// One stored picture as a `data:` URL, for the remote browser (the app itself loads
/// `paper://localhost/fig/<sha>/<n>.jpg`).
#[tauri::command]
pub async fn figure_image(core: Svc<'_>, sha256: String, n: u32, small: bool) -> CmdResult<String> {
    use base64::Engine;
    let lib = core.library().clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || lib.figure_bytes(&sha256, n, small)).await.map_err(s)?.map_err(s)?;
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Starts the pipeline on a background task. No-op while a run is active.
#[tauri::command]
pub fn start_scan(app: AppHandle, core: Svc<'_>) -> CmdResult<()> {
    let lib = core.library().clone();
    if lib.is_running() {
        return Ok(());
    }
    tauri::async_runtime::spawn(async move {
        let (a1, a2) = (app.clone(), app.clone());
        let res = lib
            .run_pipeline(
                RunOptions::default(),
                move |p| {
                    let _ = a1.emit("pipeline-progress", p);
                },
                move || {
                    let _ = a2.emit("library-changed", ());
                },
            )
            .await;
        if let Err(e) = res {
            eprintln!("scan failed: {e}");
        }
        let _ = app.emit("library-changed", ());
    });
    Ok(())
}

#[tauri::command]
pub fn cancel_scan(core: Svc<'_>) -> CmdResult<()> {
    core.library().cancel_run();
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_works(
    core: Svc<'_>,
    offset: i64,
    limit: i64,
    sort: String,
    books_only: Option<bool>,
) -> CmdResult<Page<WorkSummary>> {
    let sort = WorkSort::parse(&sort).ok_or_else(|| format!("unknown sort {sort:?}"))?;
    core.library().list_works(offset, limit, sort, books_only.unwrap_or(false)).map_err(s)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_works(
    core: Svc<'_>,
    text: String,
    year_from: Option<i32>,
    year_to: Option<i32>,
    offset: i64,
    limit: i64,
) -> CmdResult<Page<SearchHit>> {
    core.library()
        .search(&text, year_from, year_to, offset, limit)
        .map_err(s)
}

/// A sentence ("the secondary-electron paper by Xueming Li") → the papers the bulk model judges
/// to fit, best first, with a reason each. Two model calls; takes seconds.
#[tauri::command]
pub async fn find_papers(core: Svc<'_>, text: String, limit: usize) -> CmdResult<paperca_core::FindResult> {
    core.find_papers(&text, limit.clamp(1, 30)).await.map_err(s)
}

/// What the Downloads organizer proposes for `~/Downloads` (moves nothing).
#[tauri::command]
pub async fn organize_plan(core: Svc<'_>) -> CmdResult<paperca_core::OrganizePlan> {
    core.library().organize_plan().map_err(s)
}

/// Carry out the plan for these paths (each as the current plan says).
#[tauri::command]
pub async fn organize_apply(core: Svc<'_>, paths: Vec<String>) -> CmdResult<paperca_core::OrganizeResult> {
    core.library().organize_apply(&paths).map_err(s)
}

/// The organizer's mode (`confirm` | `auto` | `off`) and check interval in minutes.
#[tauri::command(rename_all = "snake_case")]
pub fn set_organize_settings(core: Svc<'_>, mode: paperca_store::InboxMode, interval_minutes: u32) -> CmdResult<()> {
    core.set_organize_settings(mode, interval_minutes).map_err(s)
}

/// What to do with a subfolder of ~/Downloads: `each` | `ignore`, or null to be asked again.
#[tauri::command]
pub fn organize_set_folder(core: Svc<'_>, path: String, choice: Option<paperca_core::FolderChoice>) -> CmdResult<()> {
    core.library().organize_set_folder(&path, choice).map_err(s)
}

/// Put an organized file back; returns its path.
#[tauri::command(rename_all = "snake_case")]
pub async fn organize_undo(core: Svc<'_>, move_id: i64) -> CmdResult<String> {
    core.library().organize_undo(move_id).map_err(s)
}

/// Moves and trashes of the last 30 days that can still be undone, newest first.
#[tauri::command]
pub async fn organize_recent(core: Svc<'_>) -> CmdResult<Vec<paperca_core::OrganizedMove>> {
    core.library().organize_recent().map_err(s)
}

/// The quick first answer to a sentence (semantic vectors only, a second or two), shown while
/// `find_papers` picks and explains. Empty without vectors.
#[tauri::command]
pub async fn find_quick(core: Svc<'_>, text: String, limit: usize) -> CmdResult<Vec<paperca_core::FoundPaper>> {
    core.find_quick(&text, limit).await.map_err(s)
}

/// Papers most like this one by meaning (semantic vectors; no API call).
#[tauri::command]
pub fn similar_works(core: Svc<'_>, id: i64, limit: usize) -> CmdResult<Vec<paperca_core::FoundPaper>> {
    core.similar_works(id, limit).map_err(s)
}

/// Papers with a page that looks like this image (base64 PNG/JPEG, e.g. pasted).
#[tauri::command]
pub async fn find_by_image(core: Svc<'_>, data: String, limit: usize) -> CmdResult<Vec<paperca_core::FoundPaper>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|_| "图片数据坏了".to_string())?;
    core.find_by_image(bytes, limit).await.map_err(s)
}

/// The same for an image file (dropped on the window or picked): read here, PNG/JPEG only.
#[tauri::command]
pub async fn find_by_image_file(core: Svc<'_>, path: String, limit: usize) -> CmdResult<Vec<paperca_core::FoundPaper>> {
    let p = expand_tilde(&path);
    let meta = std::fs::metadata(&p).map_err(|e| format!("读不到 {path}：{e}"))?;
    if !meta.is_file() || meta.len() > paperca_core::MAX_IMAGE_BYTES as u64 {
        return Err("不是图片文件，或者太大（超过 10 MB）".into());
    }
    let bytes = std::fs::read(&p).map_err(|e| format!("读不到 {path}：{e}"))?;
    core.find_by_image(bytes, limit).await.map_err(s)
}

/// A native picker for one PNG/JPEG image; `None` when cancelled.
#[tauri::command]
pub async fn pick_image(app: AppHandle) -> CmdResult<Option<String>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    app.dialog().file().add_filter("图片", &["png", "jpg", "jpeg"]).pick_file(move |path| {
        let _ = tx.send(path);
    });
    match rx.await.map_err(s)? {
        Some(p) => Ok(Some(p.into_path().map_err(s)?.to_string_lossy().into_owned())),
        None => Ok(None),
    }
}

/// Discipline and sub-field of each work, for the sidebar tree. Works with no row are absent.
#[tauri::command]
pub fn work_fields(core: Svc<'_>) -> CmdResult<Vec<paperca_core::WorkField>> {
    core.library().work_fields().map_err(s)
}

/// Research topics (communities of the cites + similar graph), largest first.
#[tauri::command]
pub fn graph_topics(core: Svc<'_>) -> CmdResult<Vec<paperca_core::Topic>> {
    core.library().graph_topics().map_err(s)
}

/// A topic's works and the edges among them.
#[tauri::command]
pub fn graph_topic(core: Svc<'_>, id: i64) -> CmdResult<paperca_core::Subgraph> {
    core.library().graph_topic(id).map_err(s)
}

/// The works within `hops` (1–2) of a work, with the edges among them.
#[tauri::command]
pub fn graph_neighborhood(core: Svc<'_>, id: i64, hops: usize) -> CmdResult<paperca_core::Subgraph> {
    core.library().graph_neighborhood(id, hops).map_err(s)
}

/// Citations within the library, concepts, topic and paper card of one work.
#[tauri::command]
pub fn work_graph(core: Svc<'_>, id: i64) -> CmdResult<paperca_core::WorkGraph> {
    core.library().work_graph(id).map_err(s)
}

/// The most used concepts.
#[tauri::command]
pub fn graph_concepts(core: Svc<'_>, limit: i64) -> CmdResult<Vec<paperca_core::Concept>> {
    core.library().graph_concepts(limit.clamp(1, 1000)).map_err(s)
}

/// The works with a concept.
#[tauri::command]
pub fn concept_works(core: Svc<'_>, id: i64) -> CmdResult<Vec<WorkSummary>> {
    core.library().concept_works(id).map_err(s)
}

#[tauri::command]
pub async fn get_work(core: Svc<'_>, id: i64) -> CmdResult<WorkDetail> {
    core.library().get_work(id).map_err(s)
}

#[tauri::command]
pub async fn list_unresolved(
    core: Svc<'_>,
    offset: i64,
    limit: i64,
    group: Option<String>,
) -> CmdResult<Page<UnresolvedPdf>> {
    // "likely" | "unsure" | "not_paper" | "supplement"; absent = every group.
    let group = match group.as_deref() {
        None => None,
        Some(g) => Some(UnresolvedGroup::parse(g).ok_or_else(|| format!("unknown group: {g}"))?),
    };
    core.library().list_unresolved(offset, limit, group).map_err(s)
}

/// What the unresolved list and the plain-file reader show for one blob.
#[derive(Serialize)]
pub struct VerdictBody {
    #[serde(flatten)]
    state: FileVerdict,
    /// A one-file pipeline run was started (`paper` / `book` only).
    started: bool,
}

/// Record 是论文 / 是书 / 不是论文. `paper` and `book` start the normal stages for that
/// file alone (metadata, then extraction, indexing, and filing when the organizer is on
/// automatic). If a scan is already running, the run waits for it.
#[tauri::command(rename_all = "snake_case")]
pub fn set_file_verdict(app: AppHandle, core: Svc<'_>, sha256: String, verdict: String) -> CmdResult<VerdictBody> {
    let state = core.library().set_file_verdict(&sha256, &verdict).map_err(s)?;
    let _ = app.emit("library-changed", ());
    let started = matches!(state.verdict.as_deref(), Some("paper" | "book")) && state.work_id.is_none();
    if started {
        spawn_file_run(app, core.library().clone(), sha256);
    }
    Ok(VerdictBody { state, started })
}

/// Undo a wrong click. Does not delete a work the file has already become.
#[tauri::command(rename_all = "snake_case")]
pub fn clear_file_verdict(app: AppHandle, core: Svc<'_>, sha256: String) -> CmdResult<VerdictBody> {
    let state = core.library().clear_file_verdict(&sha256).map_err(s)?;
    let _ = app.emit("library-changed", ());
    Ok(VerdictBody { state, started: false })
}

/// Current verdict of one file (the reader tab refreshes from this).
#[tauri::command(rename_all = "snake_case")]
pub fn file_state(core: Svc<'_>, sha256: String) -> CmdResult<VerdictBody> {
    let state = core.library().file_verdict(&sha256).map_err(s)?.ok_or_else(|| "没有这个文件".to_string())?;
    Ok(VerdictBody { state, started: false })
}

/// Run the stages for `sha` once nothing else is running. Gives up if the verdict was
/// undone or the file is already a work.
fn spawn_file_run(app: AppHandle, lib: Library, sha: String) {
    tauri::async_runtime::spawn(async move {
        loop {
            while lib.is_running() {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
            let go = match lib.file_verdict(&sha) {
                Ok(Some(v)) => matches!(v.verdict.as_deref(), Some("paper" | "book")) && v.work_id.is_none(),
                _ => false,
            };
            if !go {
                let _ = app.emit("library-changed", ());
                break;
            }
            let (a1, a2) = (app.clone(), app.clone());
            match lib
                .run_pipeline(
                    RunOptions { only_sha: Some(sha.clone()), ..Default::default() },
                    move |p| {
                        let _ = a1.emit("pipeline-progress", p);
                    },
                    move || {
                        let _ = a2.emit("library-changed", ());
                    },
                )
                .await
            {
                Ok(_) => {
                    let _ = app.emit("library-changed", ());
                    break;
                }
                Err(e) if e.to_string().contains("already running") => continue,
                Err(e) => {
                    eprintln!("verdict run failed: {e}");
                    let _ = app.emit("library-changed", ());
                    break;
                }
            }
        }
    });
}

#[tauri::command]
pub async fn list_duplicates(core: Svc<'_>) -> CmdResult<Vec<DupGroup>> {
    core.library().list_duplicates().map_err(s)
}

#[cfg(target_os = "macos")]
fn run_open(args: &[&str], path: &str) -> CmdResult<()> {
    let status = std::process::Command::new("open")
        .args(args)
        .arg(path)
        .status()
        .map_err(s)?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("open exited with {status}"))
    }
}

/// The file or link with its default app (`open`).
#[cfg(target_os = "macos")]
fn open_default(path: &str) -> CmdResult<()> {
    run_open(&[], path)
}

/// The file selected in Finder (`open -R`).
#[cfg(target_os = "macos")]
fn reveal(path: &str) -> CmdResult<()> {
    run_open(&["-R"], path)
}

/// The file or link with its default app (`ShellExecuteW`, verb `open`).
#[cfg(windows)]
fn open_default(path: &str) -> CmdResult<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};
    // SAFETY: NUL-terminated wide strings that live for the call; no owner window.
    let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL) };
    // Values above 32 mean success.
    if r.0 as isize > 32 { Ok(()) } else { Err(format!("ShellExecuteW failed ({})", r.0 as isize)) }
}

/// The file selected in an Explorer window. Explorer wants the path quoted after the comma
/// and exits with 1 even when it worked, so the status is not looked at.
#[cfg(windows)]
fn reveal(path: &str) -> CmdResult<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn().map(|_| ()).map_err(s)
}

/// Opens with the default app. Only paths recorded in the `files` table are accepted.
#[tauri::command]
pub fn open_path(core: Svc<'_>, path: String) -> CmdResult<()> {
    core.library().check_known_path(&path).map_err(s)?;
    open_default(&path)
}

/// Reveals in Finder (`open -R`). Only paths recorded in the `files` table are accepted.
#[tauri::command]
pub fn open_privacy_settings() -> CmdResult<()> {
    if !cfg!(target_os = "macos") {
        return Err("只有 macOS 有文件夹访问权限设置".into());
    }
    std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders")
        .status()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Opens a web or mail link from a PDF in the default browser. Only `http(s):` and `mailto:`.
#[tauri::command]
pub fn open_url(url: String) -> CmdResult<()> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")) {
        return Err("only web and mail links can be opened".into());
    }
    open_default(&url)
}

#[tauri::command]
pub fn reveal_path(core: Svc<'_>, path: String) -> CmdResult<()> {
    core.library().check_known_path(&path).map_err(s)?;
    reveal(&path)
}

// ---------------------------------------------------------------------------- iCloud placeholders
// Contract: docs/m1-ipc.md. Events: `icloud-progress` (IcloudProgress), `icloud-finished`
// (IcloudSummary), plus `library-changed`.

/// Placeholders the last scan recorded, each with a "looks like a paper" verdict. Reads the
/// database and Spotlight only; never opens a file.
#[tauri::command]
pub async fn list_icloud_pdfs(core: Svc<'_>) -> CmdResult<IcloudListing> {
    core.library().list_icloud().await.map_err(s)
}

/// Downloads the given placeholders in the background, then processes them and copies the
/// papers into the library. Refused while a scan or another download runs.
#[tauri::command]
pub fn download_icloud(app: AppHandle, core: Svc<'_>, paths: Vec<String>) -> CmdResult<()> {
    let lib = core.library().clone();
    if lib.is_running() {
        return Err("a scan or download is already running".into());
    }
    tauri::async_runtime::spawn(async move {
        let (a1, a2) = (app.clone(), app.clone());
        let res = lib
            .download_icloud(
                paths,
                DownloadOptions::default(),
                move |p| {
                    let _ = a1.emit("icloud-progress", p);
                },
                move || {
                    let _ = a2.emit("library-changed", ());
                },
            )
            .await;
        match res {
            Ok(summary) => {
                let _ = app.emit("icloud-finished", summary);
            }
            // The library already emitted an `icloud-progress` with stage "error".
            Err(e) => eprintln!("icloud download failed: {e}"),
        }
        let _ = app.emit("library-changed", ());
    });
    Ok(())
}

#[tauri::command]
pub fn cancel_icloud(core: Svc<'_>) -> CmdResult<()> {
    core.library().cancel_run();
    Ok(())
}

// ---------------------------------------------------------------------------- M4 agent
// Contract: docs/m4-agent.md.

type AgentSvc<'a> = State<'a, Arc<Agent>>;

/// One user message → one agent turn, streamed through `on_event`. Resolves with the
/// session id after `done` or `error`; errs (no events) while the session has a running turn.
/// `backend` ("codex" / "grok"; absent: our own agent) picks who answers a new conversation.
#[tauri::command(rename_all = "snake_case")]
pub async fn agent_send(
    agent: AgentSvc<'_>,
    session_id: Option<String>,
    text: String,
    context: AgentContext,
    backend: Option<String>,
    images: Option<Vec<ImagePayload>>,
    on_event: Channel<AgentEvent>,
) -> CmdResult<String> {
    let backend = match backend.as_deref() {
        None | Some("") | Some("paperca") => None,
        Some(b) => Some(backend_arg(b)?),
    };
    let emit: Emit = Arc::new(move |ev| {
        let _ = on_event.send(ev);
    });
    agent.send_with(session_id, backend, &text, &images.unwrap_or_default(), &context, emit).await
}

/// An image file on this Mac (dropped on the assistant), read for sending: its bytes as base64.
#[tauri::command]
pub fn agent_read_image(path: String) -> CmdResult<String> {
    paperca_agent::images::read_file(std::path::Path::new(&path))
}

/// A picture sent earlier (a file name from `agent_history`) as a `data:` URL.
#[tauri::command(rename_all = "snake_case")]
pub fn agent_image(agent: AgentSvc<'_>, name: String) -> CmdResult<String> {
    agent.image_data_url(&name)
}

/// The external agents: whether their command line tool is found, and whether our skill and
/// MCP server are in the user's own setup of it.
#[tauri::command]
pub fn agent_backends() -> CmdResult<Vec<serde_json::Value>> {
    use paperca_agent::external::{available, installed_globally};
    Ok([Backend::Codex, Backend::Grok]
        .into_iter()
        .map(|b| serde_json::json!({ "id": b.as_str(), "available": available(b), "installed": installed_globally(b) }))
        .collect())
}

fn backend_arg(b: &str) -> CmdResult<Backend> {
    Backend::parse(b).ok_or_else(|| format!("不认识的助手：{b}"))
}

/// The Codex / Grok command line tools on this Mac: where and which version.
#[tauri::command]
pub async fn cli_info() -> Vec<paperca_agent::cli::CliInfo> {
    futures::future::join_all([Backend::Codex, Backend::Grok].map(paperca_agent::cli::info)).await
}

/// The tool's newest release, compared with `version`.
#[tauri::command]
pub async fn cli_latest(backend: String, version: Option<String>) -> CmdResult<paperca_agent::cli::CliLatest> {
    Ok(paperca_agent::cli::latest(backend_arg(&backend)?, version.as_deref()).await)
}

/// On the user's click: the tool's own updater. The version afterwards.
#[tauri::command]
pub async fn cli_update(backend: String) -> CmdResult<Option<String>> {
    paperca_agent::cli::update(backend_arg(&backend)?).await
}

/// The models Codex / Grok offers to the signed-in account.
#[tauri::command]
pub async fn cli_models(backend: String) -> CmdResult<Vec<paperca_agent::cli::CliModel>> {
    paperca_agent::cli::models(backend_arg(&backend)?).await
}

/// The model and reasoning effort chosen for Codex / Grok (`null`: its own default).
#[tauri::command]
pub fn agent_model(agent: AgentSvc<'_>, backend: String) -> CmdResult<serde_json::Value> {
    let c = agent.external_choice(backend_arg(&backend)?);
    Ok(serde_json::json!({ "model": c.model, "effort": c.effort }))
}

/// Choose the model and effort Codex / Grok answers with; `null` goes back to its own default.
#[tauri::command]
pub fn set_agent_model(agent: AgentSvc<'_>, backend: String, model: Option<String>, effort: Option<String>) -> CmdResult<()> {
    agent.set_external_choice(backend_arg(&backend)?, &paperca_agent::external::Choice { model, effort })
}

/// On the user's click: our skill and MCP server into their own Codex / Grok.
#[tauri::command]
pub async fn agent_install(agent: AgentSvc<'_>, backend: String) -> CmdResult<()> {
    let cfg = agent.external().ok_or("没有配置外部助手")?;
    paperca_agent::external::install_globally(cfg, backend_arg(&backend)?).await
}

/// Undo `agent_install`.
#[tauri::command]
pub async fn agent_uninstall(backend: String) -> CmdResult<()> {
    paperca_agent::external::uninstall_globally(backend_arg(&backend)?).await
}

/// Take the `turn`-th stored question (0-based) and its answer out of a conversation.
#[tauri::command(rename_all = "snake_case")]
pub async fn agent_delete_turn(agent: AgentSvc<'_>, session_id: String, turn: usize) -> CmdResult<()> {
    agent.delete_turn(&session_id, turn).await
}

/// Stops the running turn at its next event; `done` follows with `cancelled: true`.
#[tauri::command(rename_all = "snake_case")]
pub fn agent_cancel(agent: AgentSvc<'_>, session_id: String) -> CmdResult<()> {
    agent.cancel(&session_id);
    Ok(())
}

/// Drops the session from memory (it stays in the database; `agent_delete` removes it).
#[tauri::command(rename_all = "snake_case")]
pub fn agent_reset(agent: AgentSvc<'_>, session_id: String) -> CmdResult<()> {
    agent.reset(&session_id);
    Ok(())
}

/// Stored conversations, most recent first.
#[tauri::command]
pub fn agent_sessions(agent: AgentSvc<'_>, limit: i64) -> CmdResult<Vec<paperca_agent::SessionInfo>> {
    Ok(agent.list(limit.clamp(1, 500)))
}

/// A stored conversation for display (questions, answer text, tool calls).
#[tauri::command(rename_all = "snake_case")]
pub async fn agent_history(agent: AgentSvc<'_>, session_id: String) -> CmdResult<Vec<paperca_agent::HistoryTurn>> {
    agent.history(&session_id).await.ok_or_else(|| "找不到这个对话".to_string())
}

/// Deletes a conversation for good.
#[tauri::command(rename_all = "snake_case")]
pub fn agent_delete(agent: AgentSvc<'_>, session_id: String) -> CmdResult<()> {
    agent.delete(&session_id);
    Ok(())
}

/// Window state the UI keeps across launches (open tabs, pane widths, the chosen assistant), as
/// one JSON object. Kept in the database: WebKit's localStorage loses recent writes at exit.
const UI_STATE: &str = "ui.state";

#[tauri::command]
pub fn ui_state_get(core: Svc<'_>) -> CmdResult<serde_json::Value> {
    Ok(core.store().settings().get::<serde_json::Value>(UI_STATE).map_err(|e| e.to_string())?.unwrap_or_else(|| serde_json::json!({})))
}

#[tauri::command]
pub fn ui_state_set(core: Svc<'_>, state: serde_json::Value) -> CmdResult<()> {
    core.store().settings().set(UI_STATE, &state).map_err(|e| e.to_string())
}

/// 「不是论文」 for a work in the library (its files stay where they are).
#[tauri::command(rename_all = "snake_case")]
pub fn dismiss_work(app: AppHandle, core: Svc<'_>, work_id: i64) -> CmdResult<()> {
    core.library().dismiss_work(work_id).map_err(s)?;
    let _ = app.emit("library-changed", ());
    Ok(())
}

/// The user's own discipline and sub-field for a work.
#[tauri::command(rename_all = "snake_case")]
pub fn set_work_field(app: AppHandle, core: Svc<'_>, work_id: i64, discipline: String, subfield: String) -> CmdResult<()> {
    core.library().set_work_field(work_id, &discipline, &subfield).map_err(s)?;
    let _ = app.emit("library-changed", ());
    Ok(())
}

/// The disciplines, with the sub-fields in use under each (the edit control's choices).
#[tauri::command]
pub fn field_choices(core: Svc<'_>) -> CmdResult<Vec<(String, Vec<String>)>> {
    core.library().field_choices().map_err(s)
}
