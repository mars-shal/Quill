//! Starts the local search backend before research needs it. The work lives in
//! `quill_core::search`, which the native app shares; this wires it to Tauri's
//! data folder and async runtime.

use tauri::Manager;

/// Kick off the check without waiting for it. Errors are logged, never surfaced
/// as a dialog: a reader who writes without research is still writing.
pub fn ensure_local_search(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let dir = match app.path().app_data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                tracing::info!(%error, "local search was not started: no app-data directory");
                return;
            }
        };
        if let Err(reason) = quill_core::search::ensure(&dir).await {
            tracing::info!(%reason, "local search was not started; research keeps its scraper fallback");
        }
    });
}

/// Kill the bundled server. Safe when nothing is running.
pub fn stop() {
    quill_core::search::stop();
}
