// The built-in browser: each browser tab is a child webview of the main window, laid over the
// tab's content area (the UI reports where that is). One persistent website data store of its
// own, so sign-ins (ChatGPT, publishers) are remembered across launches and kept apart from
// the app's own UI: a WKWebsiteDataStore identifier on macOS, a WebView2 user data folder of
// its own on Windows. A PDF downloaded here goes into the library (paperca_core::import).

use paperca_core::Core;
use paperca_core::import::{ImportStep, Imported, free_path, staging_dir};
use paperca_core::webpage::{WebPage, web_cache_dir};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, WebviewUrl};

type CmdResult<T> = Result<T, String>;

/// The browser's own website data store (cookies, local storage), kept across launches.
#[cfg(target_os = "macos")]
const DATA_STORE: [u8; 16] = *b"paperca-browser1";
/// Sites that refuse unknown embedded browsers get the Safari this webview really is.
/// (WebView2's own user agent already names the Edge it is.)
#[cfg(target_os = "macos")]
const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15";

/// The browser's own website data: cookies, sign-ins and cache, apart from the app's UI.
#[cfg(target_os = "macos")]
fn own_data_store(b: WebviewBuilder<tauri::Wry>, _app: &AppHandle) -> WebviewBuilder<tauri::Wry> {
    b.user_agent(USER_AGENT).data_store_identifier(DATA_STORE)
}

/// A WebView2 user data folder of its own (`<data>/browser-webview2`); WebView2 runs a
/// separate browser process for it.
#[cfg(not(target_os = "macos"))]
fn own_data_store(b: WebviewBuilder<tauri::Wry>, app: &AppHandle) -> WebviewBuilder<tauri::Wry> {
    let dir = app.state::<Arc<Core>>().library().data_dir().join("browser-webview2");
    let _ = std::fs::create_dir_all(&dir);
    b.data_directory(dir)
}

/// Downloads in flight: url → where the file goes (macOS does not report it when finished).
#[derive(Default)]
pub struct Downloads(Mutex<HashMap<String, PathBuf>>);

/// What the browser keeps of its pages for the assistant (paperca_core::webpage): the last
/// page of each tab, the PDFs being saved to the temporary area, and the tab in front.
#[derive(Default)]
pub struct Pages {
    by_tab: Mutex<HashMap<String, WebPage>>,
    /// url → tab, for PDFs downloading into the temporary area (not into the library).
    caching: Mutex<HashMap<String, String>>,
    /// Tabs whose 加入论文库 came while their PDF was still downloading into the temporary
    /// area: imported as soon as it is there.
    save_when_cached: Mutex<std::collections::HashSet<String>>,
    front: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tell the library which page the assistant should see.
fn publish_front(app: &AppHandle) {
    let pages = app.state::<Pages>();
    let front = lock(&pages.front).clone();
    let page = front.and_then(|k| lock(&pages.by_tab).get(&k).cloned());
    let core = app.state::<Arc<Core>>();
    let _ = core.library().set_current_web_page(page.as_ref());
}

/// After a page has loaded: keep its text, or, for a PDF, save the file to the temporary area.
fn keep_page(app: &AppHandle, key: &str, w: &tauri::Webview) {
    let js = "(() => ({ ct: document.contentType, url: location.href, title: document.title || '', \
              text: document.contentType === 'application/pdf' ? '' : (document.body ? document.body.innerText : '').slice(0, 400000) }))()";
    let (app, key) = (app.clone(), key.to_string());
    let w2 = w.clone();
    let _ = w.eval_with_callback(js, move |r| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&r) else { return };
        let url = v["url"].as_str().unwrap_or("").to_string();
        // A PDF shown inline has no title: its file name stands in.
        let title = match v["title"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => t.to_string(),
            None => url_file_name(&url),
        };
        if url.is_empty() || url == "about:blank" {
            return;
        }
        let pages = app.state::<Pages>();
        let dir = web_cache_dir(app.state::<Arc<Core>>().library().data_dir());
        let _ = std::fs::create_dir_all(&dir);
        let mut page = WebPage { url: url.clone(), title: title.clone(), pdf: None, text: None };
        if v["ct"] == "application/pdf" {
            let same = lock(&pages.by_tab).get(&key).filter(|p| p.url == url && p.pdf.as_ref().is_some_and(|f| f.is_file())).cloned();
            if let Some(p) = same {
                if let Some(f) = &p.pdf {
                    check_known(&app, &key, &url, f);
                }
                page = p;
            } else {
                lock(&pages.caching).insert(url.clone(), key.clone());
                let _ = w2.eval(DOWNLOAD_PAGE);
            }
        } else {
            let file = dir.join(format!("{key}.txt"));
            let text = v["text"].as_str().unwrap_or("");
            if std::fs::write(&file, text).is_ok() {
                app.state::<Arc<Core>>().library().note_web_cache_write(text.len() as u64);
                page.text = Some(file);
            }
        }
        lock(&pages.by_tab).insert(key.clone(), page);
        let _ = app.emit("browser-page", PageState { key: key.clone(), url, loading: false, title: Some(title) });
        if lock(&pages.front).as_deref() == Some(key.as_str()) {
            publish_front(&app);
        }
    });
}

/// Download the page in front (a PDF shown inline) the way a download link would.
const DOWNLOAD_PAGE: &str = "(() => { const a = document.createElement('a'); a.href = location.href; a.download = ''; \
     (document.body || document.documentElement).appendChild(a); a.click(); a.remove(); })()";

/// Put the PDF kept in the temporary area for `url` into the staging folder and import it,
/// unless the library already has this very file: then only say so (the UI opens it).
fn save_kept(app: &AppHandle, key: &str, url: &str, pdf: &std::path::Path) -> CmdResult<()> {
    let name = url_file_name(url);
    let _ = app.emit("browser-download", DownloadState::Started { key: key.into(), name: name.clone() });
    let core = app.state::<Arc<Core>>().inner().clone();
    let (app, key, pdf) = (app.clone(), key.to_string(), pdf.to_path_buf());
    tauri::async_runtime::spawn(async move {
        let c = core.clone();
        let p = pdf.clone();
        let known = tauri::async_runtime::spawn_blocking(move || c.library().known_file(&p)).await.ok().and_then(|r| r.ok()).flatten();
        if let Some((work_id, title)) = known {
            let result = Imported::AlreadyThere { work_id, title };
            let _ = app.emit("browser-download", DownloadState::Imported { key, name, result });
            return;
        }
        let dir = staging_dir(core.library().data_dir());
        let dest = free_path(&dir, &name);
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(&pdf, &dest)) {
            let _ = app.emit("browser-download", DownloadState::Failed { key, name, error: e.to_string() });
            return;
        }
        import(&app, &key, dest, name);
    });
    Ok(())
}

/// A PDF the browser has just shown: tell the tab when the library already has this file.
fn check_known(app: &AppHandle, key: &str, url: &str, pdf: &std::path::Path) {
    let core = app.state::<Arc<Core>>().inner().clone();
    let (app, key, url, pdf) = (app.clone(), key.to_string(), url.to_string(), pdf.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || {
        if let Ok(Some((work_id, title))) = core.library().known_file(&pdf) {
            let _ = app.emit("browser-known", serde_json::json!({ "key": key, "url": url, "work_id": work_id, "title": title }));
        }
    });
}

/// Import a downloaded PDF from the staging folder and report the result.
fn import(app: &AppHandle, key: &str, dest: PathBuf, name: String) {
    let core = app.state::<Arc<Core>>().inner().clone();
    let (app, key) = (app.clone(), key.to_string());
    tauri::async_runtime::spawn(async move {
        let a = app.clone();
        let (a2, k2, n2) = (app.clone(), key.clone(), name.clone());
        let on_step = move |step: ImportStep| {
            let _ = a2.emit("browser-download", DownloadState::Working { key: k2.clone(), name: n2.clone(), step });
        };
        let r = core.library().import_download(&dest, on_step, move || {
            let _ = a.emit("library-changed", ());
        });
        let ev = match r.await {
            Ok(result) => DownloadState::Imported { key, name, result },
            Err(e) => DownloadState::Failed { key, name, error: e.to_string() },
        };
        let _ = app.emit("browser-download", ev);
        let _ = app.emit("library-changed", ());
    });
}

fn label(key: &str) -> String {
    format!("web-{}", key.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>())
}

#[derive(Clone, Serialize)]
struct PageState {
    key: String,
    url: String,
    loading: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DownloadState {
    Started { key: String, name: String },
    Working { key: String, name: String, step: ImportStep },
    Imported { key: String, name: String, result: Imported },
    Saved { key: String, name: String, path: String },
    Failed { key: String, name: String, error: String },
}

/// How far the main webview's page starts below the view's top (the title bar), in points.
/// The UI reports positions in its page; Tauri's sizes do not show this, so it is measured.
static TOP_INSET: Mutex<f64> = Mutex::new(0.0);

/// The main webview's native view, for [`measure`].
#[cfg(target_os = "macos")]
static MAIN_VIEW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Remember the main webview's native view (setup).
#[cfg(target_os = "macos")]
pub fn remember_main(app: &AppHandle) {
    let Some(main) = app.get_webview("main") else { return };
    let _ = main.with_webview(|pw| MAIN_VIEW.store(pw.inner() as usize, std::sync::atomic::Ordering::SeqCst));
}

/// Windows: the title bar is outside the client area both webviews are placed in, so there
/// is nothing to measure.
#[cfg(not(target_os = "macos"))]
pub fn remember_main(_app: &AppHandle) {}

/// Windows: a WebView2 controller is not a layer and cannot be given round corners, so the
/// page keeps square ones; there is no inset to measure.
#[cfg(not(target_os = "macos"))]
fn measure(_child: &tauri::Webview) {}

/// Round the child's bottom corners, and measure [`TOP_INSET`]: the main webview spans the whole window, title bar included, and
/// its page starts below the title bar (the view's safe area). A child webview has no such
/// inset, so it is moved down by it. Runs on the main thread.
#[cfg(target_os = "macos")]
fn measure(child: &tauri::Webview) {
    let _ = child.with_webview(|pw| {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        use objc2_foundation::NSEdgeInsets;
        // The page sits at the bottom of the tab's sheet: round its bottom corners like the
        // sheet's (layer y grows upwards, so MinY is the bottom).
        // SAFETY: the child's live WKWebView; layer setters on the main thread.
        unsafe {
            let view = pw.inner() as *mut AnyObject;
            let _: () = msg_send![view, setWantsLayer: Bool::YES];
            let layer: *mut AnyObject = msg_send![view, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: 12.0f64];
                let _: () = msg_send![layer, setMaskedCorners: 3usize];
                let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
            }
        }
        let main = MAIN_VIEW.load(std::sync::atomic::Ordering::SeqCst) as *mut AnyObject;
        if main.is_null() {
            return;
        }
        // SAFETY: the main webview's live NSView; safeAreaInsets is a plain getter (macOS 11+).
        let insets: NSEdgeInsets = unsafe { msg_send![main, safeAreaInsets] };
        *TOP_INSET.lock().unwrap_or_else(|e| e.into_inner()) = insets.top.max(0.0);
    });
}

fn content_offset() -> (f64, f64) {
    (0.0, *TOP_INSET.lock().unwrap_or_else(|e| e.into_inner()))
}

fn parse_url(s: &str) -> CmdResult<Url> {
    let s = s.trim();
    let with_scheme = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    Url::parse(&with_scheme).map_err(|e| format!("网址不对：{e}"))
}

/// A file name for a PDF from its address (`…/pdf/2210.03629` → `2210.03629.pdf`).
fn url_file_name(url: &str) -> String {
    let last = Url::parse(url).ok().and_then(|u| u.path_segments().and_then(|mut s| s.next_back().map(str::to_string))).unwrap_or_default();
    let last: String = last.chars().filter(|c| !matches!(c, '/' | '\\' | ':')).collect();
    let stem = if last.is_empty() { "download".to_string() } else { last };
    if is_pdf_name(std::path::Path::new(&stem)) { stem } else { format!("{stem}.pdf") }
}

fn is_pdf_name(p: &std::path::Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn on_download(app: &AppHandle, key: &str, ev: DownloadEvent<'_>) -> bool {
    let downloads = app.state::<Downloads>();
    match ev {
        DownloadEvent::Requested { url, destination } => {
            let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download".into());
            // A PDF the user is only viewing: into the temporary area, quietly.
            if lock(&app.state::<Pages>().caching).contains_key(url.as_str()) {
                let dir = web_cache_dir(app.state::<Arc<Core>>().library().data_dir());
                let _ = std::fs::create_dir_all(&dir);
                *destination = free_path(&dir, &format!("{}.pdf", label(key)));
                downloads.0.lock().unwrap_or_else(|e| e.into_inner()).insert(url.to_string(), destination.clone());
                return true;

            }
            // PDFs go to our staging folder and on into the library; anything else stays in
            // ~/Downloads, where WebKit put it.
            if is_pdf_name(destination) || url.path().to_ascii_lowercase().ends_with(".pdf") {
                let core = app.state::<Arc<Core>>();
                let dir = staging_dir(core.library().data_dir());
                if std::fs::create_dir_all(&dir).is_ok() {
                    let name = if is_pdf_name(std::path::Path::new(&name)) { name.clone() } else { format!("{name}.pdf") };
                    *destination = free_path(&dir, &name);
                }
            }
            downloads.0.lock().unwrap_or_else(|e| e.into_inner()).insert(url.to_string(), destination.clone());
            let _ = app.emit("browser-download", DownloadState::Started { key: key.into(), name });
            true
        }
        DownloadEvent::Finished { url, path, success } => {
            // The finished URL can differ from the requested one (a redirect): then it is the
            // download of this tab still pending.
            let (req_url, dest) = {
                let mut d = lock(&downloads.0);
                match d.remove(url.as_str()) {
                    Some(p) => (url.to_string(), Some(p)),
                    None if d.len() == 1 => d.drain().next().map_or((url.to_string(), None), |(u, p)| (u, Some(p))),
                    None => (url.to_string(), None),
                }
            };
            let Some(dest) = dest.or(path) else { return true };
            let pages = app.state::<Pages>();
            let cached_for = lock(&pages.caching).remove(&req_url);
            if let Some(tab) = cached_for {
                let save = lock(&pages.save_when_cached).remove(&tab);
                if success {
                    let size = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                    app.state::<Arc<Core>>().library().note_web_cache_write(size);
                    if let Some(p) = lock(&pages.by_tab).get_mut(&tab).filter(|p| p.url == req_url) {
                        p.pdf = Some(dest.clone());
                    }
                    if lock(&pages.front).as_deref() == Some(tab.as_str()) {
                        publish_front(app);
                    }
                    if !save {
                        check_known(app, &tab, &req_url, &dest);
                    }
                    if save {
                        if let Err(error) = save_kept(app, &tab, &req_url, &dest) {
                            let _ = app.emit("browser-download", DownloadState::Failed { key: tab, name: url_file_name(&req_url), error });
                        }
                    }
                } else if save {
                    let _ = app.emit("browser-download", DownloadState::Failed { key: tab, name: url_file_name(&req_url), error: "PDF 没有下载完".into() });
                }
                return true;
            }
            let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !success {
                let _ = app.emit("browser-download", DownloadState::Failed { key: key.into(), name, error: "下载没有完成".into() });
                return true;
            }
            let core = app.state::<Arc<Core>>().inner().clone();
            if !dest.starts_with(staging_dir(core.library().data_dir())) {
                let path = dest.to_string_lossy().into_owned();
                let _ = app.emit("browser-download", DownloadState::Saved { key: key.into(), name, path });
                return true;
            }
            import(app, key, dest, name);
            true
        }
        _ => true,
    }
}

/// Open (or reuse) the webview of browser tab `key` at `url`, over the given area. Async, so
/// it runs off the main thread: on Windows, creating a webview from a command on the main
/// thread deadlocks (the creation waits for the event loop that thread is running), and every
/// later command hung with it (measured 2026-10-29).
#[tauri::command(rename_all = "snake_case")]
pub async fn browser_open(app: AppHandle, key: String, url: String, x: f64, y: f64, width: f64, height: f64) -> CmdResult<()> {
    let target = parse_url(&url)?;
    let label = label(&key);
    if let Some(w) = app.get_webview(&label) {
        return w.navigate(target).map_err(|e| e.to_string());
    }
    let window = app.get_window("main").ok_or("找不到主窗口")?;
    let (k1, k2, k3) = (key.clone(), key.clone(), key.clone());
    let (a1, a2, a3) = (app.clone(), app.clone(), app.clone());
    let builder = own_data_store(WebviewBuilder::new(&label, WebviewUrl::External(target)), &app)
        .on_page_load(move |w, p| {
            let loading = matches!(p.event(), PageLoadEvent::Started);
            let url = w.url().map(|u| u.to_string()).unwrap_or_else(|_| p.url().to_string());
            let _ = a1.emit("browser-page", PageState { key: k1.clone(), url, loading, title: None });
            if !loading {
                keep_page(&a1, &k1, &w);
            }
        })
        .on_download(move |_, ev| on_download(&a2, &k2, ev))
        // Links that open a new window open a new browser tab instead.
        .on_new_window(move |url, _| {
            let _ = a3.emit("browser-new-tab", serde_json::json!({ "from": k3, "url": url.to_string() }));
            NewWindowResponse::Deny
        });
    let child = window
        .add_child(builder, LogicalPosition::new(x, y), LogicalSize::new(width.max(1.0), height.max(1.0)))
        .map_err(|e| e.to_string())?;
    // Now the container is known: measure, then place it where it belongs.
    measure(&child);
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = app2.get_webview(&label) {
            let (dx, dy) = content_offset();
            let _ = w.set_position(LogicalPosition::new(x + dx, y + dy));
        }
    });
    Ok(())
}

/// Where the tab's content area is now; `visible: false` hides the webview (another tab is
/// in front, or a dialog covers it).
#[tauri::command(rename_all = "snake_case")]
pub fn browser_place(app: AppHandle, key: String, x: f64, y: f64, width: f64, height: f64, visible: bool) -> CmdResult<()> {
    let Some(w) = app.get_webview(&label(&key)) else { return Ok(()) };
    {
        let pages = app.state::<Pages>();
        let mut front = lock(&pages.front);
        let was = front.clone();
        if visible {
            *front = Some(key.clone());
        } else if front.as_deref() == Some(key.as_str()) {
            *front = None;
        }
        let changed = *front != was;
        drop(front);
        if changed {
            publish_front(&app);
        }
    }
    if !visible {
        return w.hide().map_err(|e| e.to_string());
    }
    let (dx, dy) = content_offset();
    w.set_position(LogicalPosition::new(x + dx, y + dy)).map_err(|e| e.to_string())?;
    w.set_size(LogicalSize::new(width.max(1.0), height.max(1.0))).map_err(|e| e.to_string())?;
    w.show().map_err(|e| e.to_string())
}

/// back / forward / reload / stop, or `save`: download the page itself (a PDF shown inline)
/// so it goes into the library like any other download.
#[tauri::command(rename_all = "snake_case")]
pub fn browser_action(app: AppHandle, key: String, action: String) -> CmdResult<()> {
    let w = app.get_webview(&label(&key)).ok_or("这个浏览器标签页已经关了")?;
    let js = match action.as_str() {
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => return w.reload().map_err(|e| e.to_string()),
        "stop" => "window.stop()",
        "save" => {
            // The PDF already kept in the temporary area goes in without downloading it again.
            let kept = lock(&app.state::<Pages>().by_tab).get(&key).cloned();
            let here = w.url().map(|u| u.to_string()).unwrap_or_default();
            if let Some((p, pdf)) = kept.and_then(|p| p.pdf.clone().filter(|f| f.is_file()).map(|f| (p, f))).filter(|(p, _)| p.url == here) {
                return save_kept(&app, &key, &p.url, &pdf);
            }
            // Still coming into the temporary area: import it when it is there (downloading
            // it a second time would only be taken for the same quiet download).
            let pages = app.state::<Pages>();
            if lock(&pages.caching).get(&here).is_some_and(|k| *k == key) {
                lock(&pages.save_when_cached).insert(key.clone());
                let _ = app.emit("browser-download", DownloadState::Started { key, name: url_file_name(&here) });
                return Ok(());
            }
            // Otherwise only a PDF shown in the page is downloaded (and so imported).
            let (app, key2) = (app.clone(), key.clone());
            let probe = format!("(() => {{ if (document.contentType !== 'application/pdf') return document.contentType; {DOWNLOAD_PAGE}; return 'pdf'; }})()");
            return w
                .eval_with_callback(probe, move |r| {
                    if r.trim_matches('"') != "pdf" {
                        let error = "这一页不是 PDF。打开论文的 PDF（比如 View PDF / 下载 PDF 链接）再点「加入论文库」".to_string();
                        let _ = app.emit("browser-download", DownloadState::Failed { key: key2.clone(), name: String::new(), error });
                    }
                })
                .map_err(|e| e.to_string());
        }
        other => return Err(format!("不认识的操作：{other}")),
    };
    w.eval(js).map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn browser_close(app: AppHandle, key: String) -> CmdResult<()> {
    if let Some(w) = app.get_webview(&label(&key)) {
        w.close().map_err(|e| e.to_string())?;
    }
    let pages = app.state::<Pages>();
    lock(&pages.by_tab).remove(&key);
    if lock(&pages.front).as_deref() == Some(key.as_str()) {
        *lock(&pages.front) = None;
        publish_front(&app);
    }
    Ok(())
}

/// The webview's current address (after redirects).
#[tauri::command(rename_all = "snake_case")]
pub fn browser_url(app: AppHandle, key: String) -> CmdResult<Option<String>> {
    Ok(app.get_webview(&label(&key)).and_then(|w| w.url().ok()).map(|u| u.to_string()))
}
