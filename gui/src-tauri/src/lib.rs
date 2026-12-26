pub mod commands;
pub mod connectors;
pub mod pipeline;
mod search;

// Persistence, credentials, export and providers live in `quill-core`, shared
// with the native app; re-exported so `crate::<module>` paths and the examples'
// `quill_lib::<module>` paths are unchanged.
use quill_core::{account, secrets, sidecar};
pub use quill_core::{
    cli_tools, db, documents, error, export, images, import, legacy, model_catalog, openrouter,
    providers, settings, ydoc,
};

use tauri::Manager;

/// WebKitGTK treats media requests as undecided unless a host handler answers,
/// and Tauri's builder hook is not reached on every WebKitGTK build. Attach the
/// audio-only allowance directly to the webview as well; camera requests fall
/// through to the cross-platform handler, which denies them.
#[cfg(target_os = "linux")]
fn allow_microphone(window: &tauri::WebviewWindow) {
    use webkit2gtk::glib::Cast;
    use webkit2gtk::{PermissionRequestExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebViewExt};

    let _ = window.with_webview(|webview| {
        let view = webview.inner();
        let _ = view.connect_permission_request(|_, request| {
            if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
                if media.is_for_audio_device() && !media.is_for_video_device() {
                    request.allow();
                    return true;
                }
            }
            false
        });
    });
}

/// Managed application state held by the Tauri core process.
pub struct AppState {
    pub pool: sqlx::SqlitePool,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    sidecar::set_build_info(env!("CARGO_PKG_VERSION"), "tauri");
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("QUILL_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let app = tauri::Builder::default()
        .on_permission_request(|_, kind| match kind {
            tauri::webview::PermissionKind::Microphone => tauri::webview::PermissionResponse::Allow,
            tauri::webview::PermissionKind::Camera => tauri::webview::PermissionResponse::Deny,
            _ => tauri::webview::PermissionResponse::Default,
        })
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let pool = tauri::async_runtime::block_on(db::init_pool())?;
            // Adopt whatever the pipeline was already using, so an existing
            // install keeps answering after the registry lands. A failure here
            // must not stop the app opening: no provider is a state the Settings
            // screen already knows how to recover from.
            if let Err(e) = tauri::async_runtime::block_on(providers::seed_from_env(
                &pool,
                providers::env_lookup,
            )) {
                eprintln!("provider seeding skipped: {e}");
            }
            // And let the environment reclaim the provider it seeded, so a key
            // corrected in `.env` takes effect on the next launch instead of
            // being ignored forever behind the copy taken at first launch.
            if let Err(e) = tauri::async_runtime::block_on(providers::sync_env_credential(
                &pool,
                providers::env_lookup,
            )) {
                eprintln!("provider environment sync skipped: {e}");
            }
            // And take the flat provider/model/endpoint an older build left in
            // the settings row into the registry, so nothing keeps reading a
            // second copy of what a run uses.
            if let Err(e) =
                tauri::async_runtime::block_on(providers::migrate_legacy_settings(&pool))
            {
                eprintln!("provider settings migration skipped: {e}");
            }
            app.manage(AppState { pool });
            app.manage(pipeline::Supervisor::default());
            // Optional, off the main thread, and never fatal: research degrades
            // to its scraper fallback when this cannot start.
            search::ensure_local_search(app.handle().clone());
            #[cfg(target_os = "linux")]
            if let Some(window) = app.get_webview_window("main") {
                allow_microphone(&window);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::list_documents,
            commands::get_document,
            commands::create_document,
            commands::update_document,
            commands::delete_document,
            commands::restore_document,
            commands::purge_document,
            commands::get_settings,
            commands::set_settings,
            commands::openrouter_connect,
            commands::openrouter_disconnect,
            commands::set_provider_secret,
            commands::get_provider_secret_status,
            commands::delete_provider_secret,
            commands::ydoc_load,
            commands::ydoc_append_update,
            commands::ydoc_compact,
            commands::ydoc_pending_count,
            commands::legacy_scan,
            commands::legacy_import,
            commands::export_document,
            commands::export_formats,
            commands::account_state,
            commands::account_sign_up,
            commands::account_sign_in,
            commands::account_refresh,
            commands::account_sign_out,
            commands::sync_config_write,
            commands::list_custom_themes,
            commands::save_custom_theme,
            pipeline::api_complete,
            pipeline::api_questionnaire,
            pipeline::api_verify,
            pipeline::api_audit,
            pipeline::api_prompt,
            pipeline::api_concept,
            pipeline::api_profile,
            pipeline::api_transcribe,
            pipeline::api_chat,
            pipeline::api_chat_stream,
            pipeline::api_cancel_chat,
            pipeline::api_pause_chat,
            pipeline::api_resume_chat,
            pipeline::api_health,
            pipeline::api_start_run,
            pipeline::api_run_status,
            pipeline::api_cancel_run,
            pipeline::api_stream_run,
            pipeline::pipeline_status,
            pipeline::usage_stats,
            pipeline::system_status,
            pipeline::pipeline_start,
            pipeline::pipeline_stop,
            commands::delete_custom_theme,
            commands::onboarding_value,
            commands::onboarding_set,
            commands::read_image_as_data_url,
            commands::read_text_file,
            commands::convert_document,
            commands::check_updates,
            commands::list_providers,
            commands::get_provider,
            commands::get_active_provider,
            commands::create_provider,
            commands::update_provider,
            commands::delete_provider,
            commands::set_active_provider,
            commands::list_provider_models,
            commands::detect_cli_tools,
            connectors::connector_orcid_status,
            connectors::connector_orcid_connect,
            connectors::connector_orcid_disconnect,
            connectors::connector_orcid_test,
            connectors::connector_dropbox_status,
            connectors::connector_dropbox_connect,
            connectors::connector_dropbox_disconnect,
            connectors::connector_dropbox_test,
            connectors::connector_zotero_status,
            connectors::connector_zotero_connect,
            connectors::connector_zotero_disconnect,
            connectors::connector_zotero_test,
            connectors::connector_zotero_items,
            connectors::connector_zotero_libraries,
        ])
        .build(tauri::generate_context!())
        .expect("error while running kahku");

    // The Python sidecar outlives the window unless it is reaped, and a leaked
    // one keeps the port against the next launch.
    app.run(|app_handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            search::stop();
            pipeline::stop_on_exit(app_handle);
        }
    });
}
