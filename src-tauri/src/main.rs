// Prevents an extra console window on Windows release builds (harmless elsewhere).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod commands;
mod paper_protocol;
mod remote;
#[cfg(target_os = "macos")]
mod webcrypto;

use paperca_core::{Core, default_db_path};
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager};

/// First Downloads check after launch (the window and the local judge settle first).
const FIRST_DOWNLOADS_CHECK: Duration = Duration::from_secs(60);

/// Every `inbox_check_interval_minutes` (read each round, so a settings change applies without a
/// restart), scan ~/Downloads and organize it (DESIGN §6.7.1). Skipped while a scan runs or when
/// the organizer is off.
fn spawn_downloads_check(app: tauri::AppHandle, core: Arc<Core>) {
    tauri::async_runtime::spawn(async move {
        let mut wait = FIRST_DOWNLOADS_CHECK;
        loop {
            tokio::time::sleep(wait).await;
            let minutes = core.store().library().inbox_check_interval_minutes().unwrap_or(60).max(1);
            wait = Duration::from_secs(u64::from(minutes) * 60);
            let a = app.clone();
            match core.library().check_downloads(move || {
                let _ = a.emit("library-changed", ());
            }).await {
                Ok(Some(r)) if r.new_files + r.modified_files + r.organized > 0 => {
                    let _ = app.emit("library-changed", ());
                }
                Ok(_) => {}
                Err(e) => eprintln!("downloads check failed: {e}"),
            }
        }
    });
}

/// `paperca-app mcp`: the library's tools as an MCP server on stdio (started by Codex / Grok as
/// their MCP server), no window. Opening a paper goes to the running app over its socket.
fn run_mcp() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    rt.block_on(async {
        let core = match Core::open(&default_db_path()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("paperca mcp: {e}");
                std::process::exit(1);
            }
        };
        let data_dir = core.library().data_dir().to_path_buf();
        let relay = paperca_agent::mcp::app_relay(data_dir.clone());
        let on_open: paperca_agent::mcp::OnOpen =
            Arc::new(move |paper, page| paperca_core::bridge::send_open(&data_dir, paper, page));
        let _ = paperca_agent::mcp::serve_stdio(Arc::new(core.library().clone()), on_open, Some(relay)).await;
    });
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        run_mcp();
        return;
    }
    #[cfg(target_os = "macos")]
    if let Some(dir) = default_db_path().parent() {
        webcrypto::install(dir);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let core = Core::open(&default_db_path())?;
            // The local chooser (llama.cpp sidecar) judges unresolved PDFs and iCloud listings.
            // It starts its llama-server on first use, and stops it on idle and at exit.
            if paperca_core::install_local_judge(core.library()).is_none() {
                eprintln!("the local judge could not start; every listing stays \"unsure\"");
            }
            let core = Arc::new(core);
            // The web cache keeps to its size and age limits (docs/SPACE.md §3).
            {
                let lib = core.library().clone();
                std::thread::spawn(move || {
                    lib.sweep_web_cache();
                });
            }
            // The assistant: the `agent` role model over this library (docs/m4-agent.md).
            // Conversations are kept in the database (agent_sessions / agent_messages).
            // Codex / Grok answer too when picked: run read-only in our own workspace, with this
            // executable (`paperca-app mcp`) as their MCP server (crates/agent/src/external.rs).
            let external = paperca_agent::external::ExternalConfig {
                workspace: core.library().data_dir().join("assistant"),
                data_dir: core.library().data_dir().to_path_buf(),
                mcp_program: std::env::current_exe()?,
                mcp_args: vec!["mcp".into()],
            };
            let agent = paperca_agent::Agent::with_store(
                Arc::new(paperca_agent::CoreModel(core.clone())),
                Arc::new(core.library().clone()),
                core.store().clone(),
            )
            .with_images_dir(core.library().data_dir().join("assistant").join("images"))
            .with_external(external);
            spawn_downloads_check(app.handle().clone(), core.clone());
            // Requests from other processes (the MCP server of an external agent, possibly in its
            // sandbox): open a paper, or run a library tool here, where the keys are.
            {
                let (dir, handle) = (core.library().data_dir().to_path_buf(), app.handle().clone());
                let src: Arc<dyn paperca_agent::PaperSource> = Arc::new(core.library().clone());
                let h2 = handle.clone();
                let on_open: paperca_agent::mcp::OnOpen = Arc::new(move |paper, page| {
                    let _ = h2.emit("open-paper", serde_json::json!({ "paper_id": paper, "page": page }));
                    Ok(())
                });
                let handler: paperca_core::bridge::Handler = Arc::new(move |v: serde_json::Value| {
                    let (src, on_open, handle) = (src.clone(), on_open.clone(), handle.clone());
                    Box::pin(async move {
                        if let Some(o) = v.get("open_paper") {
                            let _ = handle.emit("open-paper", o.clone());
                            return serde_json::json!({ "ok": true });
                        }
                        paperca_agent::mcp::relay_reply(src, &on_open, &v)
                            .await
                            .unwrap_or_else(|| serde_json::json!({ "error": "不认识的请求" }))
                    })
                });
                tauri::async_runtime::spawn(async move {
                    let r = paperca_core::bridge::listen(dir, handler).await;
                    if let Err(e) = r {
                        eprintln!("app socket: {e}");
                    }
                });
            }
            let data_dir = core.library().data_dir().to_path_buf();
            // stored paper pictures whose paper is gone from the library
            core.library().prune_figures_in_background();
            app.manage(core);
            app.manage(Arc::new(agent));
            // Remote use from a browser through the relay, when switched on (src/remote.rs).
            let remote = remote::install(app.handle(), data_dir);
            app.manage(remote);
            app.manage(browser::Downloads::default());
            app.manage(browser::Pages::default());
            browser::remember_main(app.handle());
            Ok(())
        })
        // paper://localhost/<sha256>: PDF bytes for the in-app reader (known blobs only).
        .register_asynchronous_uri_scheme_protocol("paper", |ctx, request, responder| {
            let core = ctx.app_handle().state::<Arc<Core>>().inner().clone();
            let method = request.method().as_str().to_owned();
            let path = request.uri().path().to_owned();
            let range = request
                .headers()
                .get(tauri::http::header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            std::thread::spawn(move || {
                let res = if path.starts_with("/fig/") {
                    let root = core.library().figures_dir();
                    paper_protocol::serve_figure(&method, &path, |sha, n, small| paperca_core::figures::image_file(&root, sha, n, small))
                } else {
                    paper_protocol::serve(&method, &path, range.as_deref(), |sha| {
                        core.library().blob_path(sha).ok().flatten().map(Into::into)
                    })
                };
                responder.respond(res);
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_onboarding_state,
            commands::list_providers,
            commands::save_api_key,
            commands::list_custom_providers,
            commands::save_custom_provider,
            commands::delete_custom_provider,
            commands::fetch_custom_models,
            commands::probe_custom_provider,
            commands::list_models,
            commands::test_connection,
            commands::set_model_role,
            commands::pick_folder,
            commands::set_library_settings,
            commands::complete_onboarding,
            commands::chat_once,
            commands::library_stats,
            commands::storage_usage,
            commands::clear_web_cache,
            commands::extract_figures,
            commands::figure_overview,
            commands::figure_image,
            commands::open_privacy_settings,
            commands::start_scan,
            commands::cancel_scan,
            commands::list_works,
            commands::ocr_region,
            commands::translate_box,
            commands::list_translations,
            commands::delete_translation,
            commands::work_fields,
            commands::search_works,
            commands::find_papers,
            commands::find_quick,
            commands::graph_topics,
            commands::graph_topic,
            commands::graph_neighborhood,
            commands::work_graph,
            commands::graph_concepts,
            commands::concept_works,
            commands::similar_works,
            commands::find_by_image,
            commands::find_by_image_file,
            commands::pick_image,
            commands::organize_plan,
            commands::organize_apply,
            commands::organize_undo,
            commands::organize_recent,
            commands::set_organize_settings,
            commands::organize_set_folder,
            commands::get_work,
            commands::list_unresolved,
            commands::set_file_verdict,
            commands::clear_file_verdict,
            commands::file_state,
            commands::list_duplicates,
            commands::open_path,
            commands::reveal_path,
            commands::open_url,
            commands::list_icloud_pdfs,
            commands::download_icloud,
            commands::cancel_icloud,
            commands::agent_send,
            commands::agent_cancel,
            commands::agent_delete_turn,
            commands::agent_reset,
            commands::agent_sessions,
            commands::agent_history,
            commands::agent_image,
            commands::agent_read_image,
            commands::agent_delete,
            commands::agent_backends,
            commands::cli_info,
            commands::cli_latest,
            commands::cli_update,
            commands::cli_models,
            commands::agent_model,
            commands::set_agent_model,
            commands::delete_api_key,
            commands::search_keys_saved,
            commands::save_search_key,
            commands::probe_search_source,
            commands::search_online,
            commands::agent_install,
            commands::agent_uninstall,
            commands::ui_state_get,
            commands::dismiss_work,
            commands::set_work_field,
            commands::field_choices,
            commands::ui_state_set,
            browser::browser_open,
            browser::browser_place,
            browser::browser_action,
            browser::browser_close,
            browser::browser_url,
            remote::remote_status,
            remote::remote_default_relay,
            remote::remote_enable,
            remote::remote_disable,
            remote::remote_reset,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Paperca")
        .run(|_app, event| {
            if let tauri::RunEvent::Exit = event {
                paperca_core::shutdown_local_judge();
            }
        });
}
