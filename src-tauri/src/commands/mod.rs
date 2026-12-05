//! Product command modules. One file per capability; `jobs` is the delivered
//! T10 surface, `settings` the T22 instant preferences. The Tauri bridge (T31)
//! registers these by name.

use serde_json::Value;

use transly_core::ApiError;

use crate::jobs::host::Host;

pub(crate) mod backup;
pub(crate) mod capture;
pub(crate) mod jobs;
pub(crate) mod portable;
pub(crate) mod providers;
pub(crate) mod settings;
pub(crate) mod video;

/// Route one frozen command name to its capability module.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    if command.starts_with("desktop_quick_result_") {
        return crate::quick_result::invoke(host, command, arguments);
    }
    if matches!(
        command,
        "desktop_get_state"
            | "desktop_request_permission"
            | "desktop_bind_shortcut"
            | "desktop_start_capture"
            | "desktop_stop_capture"
    ) {
        let auto_selection_enabled = host
            .db
            .get_settings()
            .ok()
            .flatten()
            .map(|record| record.value.desktop.auto_selection_enabled)
            .unwrap_or(false);
        return capture::invoke(
            &host.capture,
            command,
            arguments,
            auto_selection_enabled,
        );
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
        || command.starts_with("portable_")
    {
        return portable::invoke(host, command, arguments);
    }
    if command.starts_with("backup_") || command == "package_check" {
        return backup::invoke(host, command, arguments);
    }
    jobs::invoke(host, command, arguments)
}
