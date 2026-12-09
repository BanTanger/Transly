//! Product command modules. One file per capability; `jobs` is the delivered
//! T10 surface, `settings` the T22 instant preferences. The Tauri bridge (T31)
//! registers these by name.

use serde_json::Value;

use transly_core::ApiError;

use crate::jobs::host::Host;

pub(crate) mod backup;
pub(crate) mod capture;
pub(crate) mod diagnostics;
pub(crate) mod jobs;
pub(crate) mod portable;
pub(crate) mod providers;
pub(crate) mod settings;
pub(crate) mod speech;
pub(crate) mod video;

/// Route one frozen command name to its capability module.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    if command.starts_with("desktop_quick_result_") {
        return crate::quick_result::invoke(host, command, arguments);
    }
    if command.starts_with("speech_bar_") {
        return crate::speech_window::invoke(host, command, arguments);
    }
    if matches!(
        command,
        "desktop_get_state"
            | "desktop_request_permission"
            | "desktop_bind_shortcut"
            | "desktop_start_capture"
            | "desktop_stop_capture"
    ) {
        // Audio kinds of `desktop_start_capture` and audio capture ids of
        // `desktop_stop_capture` belong to the speech surface (T20); everything
        // else stays on the visual capture surface (T12).
        if command == "desktop_start_capture" {
            if let Some(kind) = arguments.get("kind").and_then(Value::as_str) {
                if kind == "system_audio" || kind == "microphone" {
                    return speech::invoke(host, command, arguments);
                }
            }
        }
        if command == "desktop_stop_capture" {
            if let Some(id) = arguments.get("capture_id").and_then(Value::as_str) {
                if host.speech.active_capture_id().as_deref() == Some(id) {
                    return speech::invoke(host, command, arguments);
                }
            }
        }
        let auto_selection_enabled = host
            .db
            .get_settings()
            .ok()
            .flatten()
            .map(|record| record.value.desktop.auto_selection_enabled)
            .unwrap_or(false);
        if command == "desktop_get_state" {
            // Merge the audio surface (devices + active recording) into the
            // visual capture state, so the WebView sees one desktop state.
            let mut state = capture::invoke(&host.capture, command, arguments, auto_selection_enabled)?;
            if let Some(object) = state.as_object_mut() {
                let speech = crate::speech::desktop_state(host);
                if let Some(speech) = speech.as_object() {
                    for (key, value) in speech {
                        object.insert(key.clone(), value.clone());
                    }
                }
            }
            return Ok(state);
        }
        return capture::invoke(
            &host.capture,
            command,
            arguments,
            auto_selection_enabled,
        );
    }
    if command == "retain_recording" {
        return speech::invoke(host, command, arguments);
    }
    if command.starts_with("settings_") {
        return settings::invoke(host, command, arguments);
    }
    if command.starts_with("video_") {
        return video::invoke(host, command, arguments);
    }
    if command.starts_with("models_") {
        return crate::model_operations::invoke(host, command, arguments);
    }
    if command.starts_with("provider_") {
        return providers::invoke(host, command, arguments);
    }
    if command.starts_with("glossary_")
        || command.starts_with("history_")
        || command == "list_history_items"
        || command.starts_with("portable_")
    {
        return portable::invoke(host, command, arguments);
    }
    if command.starts_with("backup_") {
        return backup::invoke(host, command, arguments);
    }
    jobs::invoke(host, command, arguments)
}
