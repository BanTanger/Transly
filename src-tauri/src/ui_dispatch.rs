//! The single WebView -> Rust entry point.
//!
//! Every call is checked against the generated command table before the Job
//! host sees it. A name outside the table is `INVALID_ARGUMENT`; a host that is
//! not mounted is a retryable `INTERNAL_ERROR`, never a silent success.

use std::sync::Mutex;

use serde_json::Value;
use tauri::State;

use transly_core::{ApiError, ErrorCode};

use crate::jobs::error::api_error;
use crate::jobs::host::JobHost;

/// Owns the one `JobHost`. `None` means this build mounted the window without a
/// usable engine/store; commands answer `error.host_unavailable` instead of
/// pretending the feature exists.
pub struct UiHost {
    host: Mutex<Option<JobHost>>,
}

impl UiHost {
    pub fn new(host: Option<JobHost>) -> Self {
        Self {
            host: Mutex::new(host),
        }
    }

    pub fn status(&self) -> &'static str {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        if guard.is_some() {
            "ready"
        } else {
            "unavailable"
        }
    }

    pub fn shutdown(&self) {
        let taken = {
            let mut guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
            guard.take()
        };
        if let Some(host) = taken {
            host.shutdown();
        }
    }
}

/// Transport-free command entry. The Tauri command wrapper and the integration
/// test call the same function.
pub fn invoke_checked(host: &UiHost, command: &str, args: Option<Value>) -> Result<Value, ApiError> {
    if !crate::ui_registry::is_registered(command) {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        ));
    }
    let guard = host.host.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(host) = guard.as_ref() else {
        return Err(api_error(
            ErrorCode::InternalError,
            "error.host_unavailable",
            true,
        ));
    };
    host.invoke(command, args.unwrap_or(Value::Object(serde_json::Map::new())))
}

#[tauri::command]
pub fn ui_invoke(
    state: State<'_, UiHost>,
    command: String,
    args: Option<Value>,
) -> Result<Value, ApiError> {
    invoke_checked(&state, &command, args)
}

#[tauri::command]
pub fn ui_commands() -> Vec<&'static str> {
    crate::ui_registry::names()
}

#[tauri::command]
pub fn ui_status(state: State<'_, UiHost>) -> &'static str {
    state.status()
}
