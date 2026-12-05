//! Speech command surface (T20): audio capture start/stop and explicit save.
//!
//! The audio kinds of `desktop_start_capture` (`system_audio` | `microphone`)
//! and the matching `desktop_stop_capture` are routed here from
//! [`crate::commands::invoke`]; `retain_recording` is the frozen save surface
//! (`docs/design/20-desktop-integration.md` §2). Every business rule lives in
//! [`crate::speech`]; this file is the thin decoder that names the frozen
//! command table.

use serde_json::Value;

use transly_core::{ApiError, ErrorCode};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;

/// Handle one `desktop_*` / `retain_recording` command for the audio surface.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "desktop_start_capture" | "desktop_stop_capture" | "retain_recording" => {
            crate::speech::invoke(host, command, arguments)
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}
