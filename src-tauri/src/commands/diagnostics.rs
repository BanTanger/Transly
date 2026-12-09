//! Diagnostic log commands (T36).
//!
//! `log_ui_event` is the only write path a WebView has into the §6 log. The
//! command accepts a closed set of fields, so a stale or hostile caller cannot
//! widen the record with user text. `get_diagnostics_log` returns the bounded
//! tail the failed-job viewer renders, and `desktop_reveal_logs` opens the
//! rotated directory in the OS file manager.
//!
//! Logging is best effort: a malformed event is dropped and still answers `ok`,
//! because a diagnostic write must never break the action it describes.

use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::ErrorCode;

use crate::logging::{self, LogEvent, LogFilter};
use crate::update::{envelope, failure};

/// One WebView diagnostic event. Every field is optional except the closed
/// `code`; unknown fields are rejected so a future caller cannot smuggle one
/// into the file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UiLogEvent {
    #[serde(default)]
    level: Option<String>,
    code: String,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    activity_id: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    target_kind: Option<String>,
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    error_code: Option<String>,
}

/// Write one WebView diagnostic event.
///
/// `code` is a closed set (`click`, `command`); anything else is dropped. The
/// sink validates each remaining field against its closed shape, so an invalid
/// value disappears instead of reaching the file.
#[tauri::command]
pub fn log_ui_event(event: Value) -> Value {
    if let Some(entry) = parse_event(event) {
        logging::log_event(entry);
    }
    envelope(Value::Null)
}

/// Parse one WebView event into a sink entry. Split from the command so the
/// closed-code rule is testable without the process-wide sink.
fn parse_event(event: Value) -> Option<LogEvent> {
    let event: UiLogEvent = serde_json::from_value(event).ok()?;
    let code = match event.code.as_str() {
        "click" => "click",
        "command" => "command",
        _ => return None,
    };
    let level = match event.level.as_deref() {
        Some("warn") => "warn",
        Some("error") => "error",
        _ => "info",
    };
    let mut entry = LogEvent::new(level, "ui", code);
    entry.action = event.action;
    entry.activity_id = event.activity_id;
    entry.command = event.command;
    entry.outcome = event.outcome;
    entry.window = event.window;
    entry.target_kind = event.target_kind;
    entry.target_id = event.target_id;
    entry.duration_ms = event.duration_ms;
    entry.error_code = event.error_code;
    Some(entry)
}

/// Read the newest matching entries. `job_id` and `activity_id` are canonical
/// ids; when both are set a line matches if either id matches.
#[tauri::command(rename_all = "snake_case")]
pub fn get_diagnostics_log(
    job_id: Option<String>,
    activity_id: Option<String>,
    limit: Option<usize>,
) -> Value {
    for (name, value) in [("job_id", &job_id), ("activity_id", &activity_id)] {
        if let Some(value) = value {
            if !logging::is_uuid(value) {
                eprintln!("transly-app warn diagnostics_invalid_{name}");
                return failure(
                    ErrorCode::InvalidArgument,
                    "command.invalid_arguments",
                    false,
                );
            }
        }
    }
    let filter = LogFilter {
        job_id,
        activity_id,
        limit: limit.unwrap_or(200),
    };
    match logging::read_entries(&filter) {
        Ok(page) => match serde_json::to_value(page) {
            Ok(value) => envelope(value),
            Err(_) => failure(ErrorCode::InternalError, "error.logs_unavailable", true),
        },
        Err(_) => failure(ErrorCode::InternalError, "error.logs_unavailable", true),
    }
}

/// Open the rotated log directory in the OS file manager.
#[tauri::command]
pub fn desktop_reveal_logs() -> Value {
    let Some(dir) = logging::log_dir() else {
        return failure(ErrorCode::InternalError, "error.logs_unavailable", false);
    };
    match reveal(&dir) {
        Ok(()) => envelope(Value::Null),
        Err(error) => {
            eprintln!("transly-app warn reveal_logs {error}");
            failure(ErrorCode::InternalError, "error.logs_unavailable", true)
        }
    }
}

fn reveal(dir: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(dir)
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = dir;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no opener",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_code_is_dropped() {
        assert!(parse_event(json!({ "code": "unknown" })).is_none());
        assert!(parse_event(json!({ "code": "click" })).is_some());
    }

    #[test]
    fn an_unknown_field_drops_the_whole_event() {
        assert!(parse_event(json!({
            "code": "click",
            "text": "user text must never reach the log",
        }))
        .is_none());
    }

    #[test]
    fn a_click_and_its_command_keep_the_activity_chain() {
        let click = parse_event(json!({
            "code": "click",
            "action": "launcher.run",
            "activity_id": "019ba100-0000-7000-8000-0000000000cc",
            "window": "launcher",
        }))
        .expect("click parses");
        assert_eq!(click.code, "click");
        assert_eq!(click.action.as_deref(), Some("launcher.run"));
        assert_eq!(
            click.activity_id.as_deref(),
            Some("019ba100-0000-7000-8000-0000000000cc")
        );

        let command = parse_event(json!({
            "code": "command",
            "action": "launcher.run",
            "activity_id": "019ba100-0000-7000-8000-0000000000cc",
            "command": "create_text_job",
            "outcome": "ok",
            "window": "launcher",
            "target_kind": "job",
            "target_id": "019ba100-0000-7000-8000-0000000000dd",
            "duration_ms": 12,
        }))
        .expect("command parses");
        assert_eq!(command.code, "command");
        assert_eq!(command.command.as_deref(), Some("create_text_job"));
        assert_eq!(command.outcome.as_deref(), Some("ok"));
        assert_eq!(command.duration_ms, Some(12));
    }

    #[test]
    fn a_non_uuid_filter_is_an_invalid_argument() {
        let reply = get_diagnostics_log(Some("/etc/passwd".to_owned()), None, None);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "INVALID_ARGUMENT");
    }

    #[test]
    fn reveal_without_an_installed_sink_is_a_classified_failure() {
        let reply = desktop_reveal_logs();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["message_key"], "error.logs_unavailable");
    }
}
