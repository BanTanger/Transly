//! Product command modules. One file per capability; `jobs` is the delivered
//! T10 surface, `settings` the T22 instant preferences. The Tauri bridge (T31)
//! registers these by name.

use serde_json::Value;

use transly_core::ApiError;

use crate::jobs::host::Host;

pub(crate) mod jobs;
pub(crate) mod portable;
pub(crate) mod providers;
pub(crate) mod settings;

/// Route one frozen command name to its capability module.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    if command.starts_with("settings_") {
        return settings::invoke(host, command, arguments);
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
    jobs::invoke(host, command, arguments)
}
