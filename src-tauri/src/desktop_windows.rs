//! Desktop window creation (T22).
//!
//! The preferences window is a real WebviewWindow, not an in-page overlay:
//! `docs/ui/components.md` §7 fixes it at 720x520 floating over the launcher.
//! Reopening focuses the existing window instead of stacking duplicates.

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

pub const PREFERENCES_LABEL: &str = "preferences";

/// Open (or focus) the preferences window.
pub fn open<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(PREFERENCES_LABEL) {
        let _ = window.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(
        app,
        PREFERENCES_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("Preferences")
    .inner_size(720.0, 520.0)
    .min_inner_size(720.0, 520.0)
    .resizable(false)
    .center()
    .build()
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// Transport entry. Every reply is the §2.9 envelope so the WebView adapter
/// keeps one code path.
#[tauri::command]
pub fn open_preferences(app: AppHandle) -> Value {
    match open(&app) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(message) => json!({
            "schema_version": 1,
            "ok": false,
            "error": {
                "code": "INTERNAL_ERROR",
                "message_key": "error.window_open",
                "retryable": true,
            },
        }),
    }
}
