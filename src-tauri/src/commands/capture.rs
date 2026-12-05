//! Capture commands (T12): per-display screenshot, AX/UIA selection,
//! clipboard assist, permission timing and shortcut registration.
//!
//! These commands are thin decoders over the [`transly_capture`] logic and the
//! injected [`Platform`] seam. The real OS FFI is supplied by the app host; the
//! developer driver and the tests inject [`transly_capture::FakePlatform`]. A
//! failure is classified through [`capture_error`] into a frozen
//! [`ErrorCode`] and a stable message key, so a transport-level result such as
//! `HOTKEY_CONFLICT` or `CLIPBOARD_CHANGED` reaches the WebView as data.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use transly_capture::{
    assist, auto_selection_allowed, plan_capture, read_selection, Capability, CaptureError,
    Clock, Display, PermissionStatus, PermissionTracker, Platform, Rect, Region, ShortcutAction,
    ShortcutRegistry, SystemClock,
};
use transly_core::{Accelerator, ApiError, ErrorCode};

use crate::jobs::error::api_error;

/// The capture capability's live state: the injected platform seam plus the
/// permission and shortcut trackers that must persist for the app's lifetime
/// (a denial stays denied; a conflict keeps its old binding).
pub(crate) struct CaptureState {
    platform: Arc<dyn Platform>,
    permissions: Mutex<PermissionTracker>,
    shortcuts: Mutex<ShortcutRegistry>,
    clock: Arc<dyn Clock>,
}

impl CaptureState {
    pub(crate) fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            permissions: Mutex::new(PermissionTracker::new()),
            shortcuts: Mutex::new(ShortcutRegistry::new()),
            clock: Arc::new(SystemClock::new()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionArgs {
    capability: Capability,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindShortcutArgs {
    action: ShortcutAction,
    #[serde(default)]
    accelerator: Option<Accelerator>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenshotArgs {
    display_id: u32,
    rect: Rect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionArgs {
    #[serde(default)]
    auto: bool,
}

/// Handle one `capture_*` command. Names are the frozen command table.
pub(crate) fn invoke(
    state: &CaptureState,
    command: &str,
    arguments: Value,
) -> Result<Value, ApiError> {
    match command {
        "capture_get_state" => Ok(get_state(state)),
        "capture_request_permission" => {
            let args: PermissionArgs = decode(arguments)?;
            let status = request_permission(state, args.capability);
            Ok(json!({ "capability": args.capability, "status": status }))
        }
        "capture_bind_shortcut" => {
            let args: BindShortcutArgs = decode(arguments)?;
            bind_shortcut(state, args.action, args.accelerator)
        }
        "capture_screenshot" => {
            let args: ScreenshotArgs = decode(arguments)?;
            screenshot(state, args)
        }
        "capture_read_selection" => {
            let args: SelectionArgs = decode(arguments)?;
            read_selection_command(state, args.auto)
        }
        "capture_translate_clipboard" => translate_clipboard(state),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

/// The display layout, permission statuses and shortcut bindings.
fn get_state(state: &CaptureState) -> Value {
    let displays: Vec<Display> = state.platform.displays().displays().to_vec();
    let mut permissions = state.permissions.lock().unwrap();
    permissions.refresh(&*state.platform);
    let permissions = permissions.snapshot();
    let shortcuts = state.shortcuts.lock().unwrap().snapshot();
    json!({
        "displays": displays,
        "permissions": permissions,
        "shortcuts": shortcuts,
    })
}

/// Ask for one capability, at most once per session.
fn request_permission(state: &CaptureState, capability: Capability) -> PermissionStatus {
    state
        .permissions
        .lock()
        .unwrap()
        .request(&*state.platform, capability)
}

/// Transactionally (re)bind one shortcut.
fn bind_shortcut(
    state: &CaptureState,
    action: ShortcutAction,
    accelerator: Option<Accelerator>,
) -> Result<Value, ApiError> {
    let mut registry = state.shortcuts.lock().unwrap();
    let previous = registry.binding(action).cloned();
    registry
        .bind(&*state.platform, action, accelerator.clone())
        .map_err(capture_error)?;
    Ok(json!({
        "action": action,
        "accelerator": accelerator,
        "previous": previous,
    }))
}

/// Capture a physical-pixel region on one display, excluding app overlays.
fn screenshot(state: &CaptureState, args: ScreenshotArgs) -> Result<Value, ApiError> {
    ensure_permission(state, Capability::ScreenCapture)?;
    let region = Region {
        display_id: transly_capture::DisplayId(args.display_id),
        rect: args.rect,
    };
    let layout = state.platform.displays();
    let plan = plan_capture(&layout, region, &state.platform.overlays()).map_err(capture_error)?;
    let shot = state
        .platform
        .capture(plan.region, &plan.hide)
        .map_err(capture_error)?;
    Ok(json!({
        "display_id": shot.region.display_id,
        "width": shot.width,
        "height": shot.height,
    }))
}

/// Read the focused control's selection, refusing passwords and secure windows.
fn read_selection_command(state: &CaptureState, auto: bool) -> Result<Value, ApiError> {
    let info = state.platform.focused_control();
    if auto && !auto_selection_allowed(&info) {
        return Err(capture_error(CaptureError::SelectionUnavailable));
    }
    let text = read_selection(&info).map_err(capture_error)?;
    Ok(json!({ "text": text }))
}

/// Read text through clipboard copy assist, restoring the original only while
/// the user has not pasted over it.
fn translate_clipboard(state: &CaptureState) -> Result<Value, ApiError> {
    let text = assist(&*state.platform, &*state.clock, Duration::from_millis(500))
        .map_err(capture_error)?;
    Ok(json!({ "text": text }))
}

/// A capability may proceed only when granted (or not required).
fn ensure_permission(state: &CaptureState, capability: Capability) -> Result<(), ApiError> {
    let status = request_permission(state, capability);
    match status {
        PermissionStatus::Granted | PermissionStatus::NotRequired => Ok(()),
        PermissionStatus::Unsupported => Err(capture_error(CaptureError::Unsupported)),
        _ => Err(capture_error(CaptureError::PermissionDenied)),
    }
}

/// Map a capture failure to a frozen [`ApiError`]. `message_key` carries the
/// transport-level classification so the WebView can localize the behaviour.
fn capture_error(error: CaptureError) -> ApiError {
    let (code, message_key) = match error {
        CaptureError::PermissionDenied => (ErrorCode::PermissionDenied, "capture.permission_denied"),
        CaptureError::HotkeyConflict => (ErrorCode::InvalidArgument, "capture.hotkey_conflict"),
        CaptureError::Cancelled => (ErrorCode::Cancelled, "capture.cancelled"),
        CaptureError::SelectionUnavailable => {
            (ErrorCode::InputRequired, "capture.selection_unavailable")
        }
        CaptureError::ClipboardChanged => (ErrorCode::InputRequired, "capture.clipboard_changed"),
        CaptureError::ProtectedContent => (ErrorCode::SourceUnavailable, "capture.protected_content"),
        CaptureError::Unsupported => (ErrorCode::PermissionDenied, "capture.unsupported"),
        CaptureError::Internal => (ErrorCode::InternalError, "capture.internal"),
    };
    api_error(code, message_key, false)
}

fn decode<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use transly_capture::{
        ControlInfo, ControlKind, Display, DisplayId, DisplayLayout, FakeClock, FakePlatform,
        PermissionTracker, Rect,
    };

    fn state(platform: FakePlatform) -> CaptureState {
        CaptureState {
            platform: Arc::new(platform),
            permissions: Mutex::new(PermissionTracker::new()),
            shortcuts: Mutex::new(ShortcutRegistry::new()),
            clock: Arc::new(FakeClock::new(0)),
        }
    }

    fn primary() -> Display {
        Display {
            id: DisplayId(0),
            bounds: Rect::new(0, 0, 2560, 1440),
            scale: 1.0,
            primary: true,
        }
    }

    #[test]
    fn get_state_reports_displays_permissions_and_shortcuts() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![primary()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Granted);
        let state = state(platform);

        let out = invoke(&state, "capture_get_state", json!({})).expect("get_state");
        assert_eq!(out["displays"].as_array().expect("displays").len(), 1);
        assert_eq!(out["displays"][0]["bounds"]["width"], 2560);
        assert_eq!(out["permissions"]["screen_capture"], "granted");
        assert_eq!(out["permissions"]["accessibility"], "unknown");
        // Nothing bound yet: every action reports null.
        assert!(out["shortcuts"]["selection"].is_null());
    }

    #[test]
    fn screenshot_captures_a_region_after_permission() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![primary()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Unknown)
            .with_permission_request(Capability::ScreenCapture, PermissionStatus::Granted);
        let state = state(platform);

        let out = invoke(
            &state,
            "capture_screenshot",
            json!({ "display_id": 0, "rect": { "x": 10, "y": 20, "width": 100, "height": 50 } }),
        )
        .expect("screenshot");
        assert_eq!(out["width"], 100);
        assert_eq!(out["height"], 50);
        assert_eq!(out["display_id"], 0);
    }

    #[test]
    fn screenshot_denied_permission_is_permission_denied() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![primary()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Denied);
        let state = state(platform);

        let error = invoke(
            &state,
            "capture_screenshot",
            json!({ "display_id": 0, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }),
        )
        .expect_err("denied screenshot");
        assert_eq!(error.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn screenshot_on_a_removed_display_cancels() {
        let platform = FakePlatform::new()
            .with_permission(Capability::ScreenCapture, PermissionStatus::Granted);
        let state = state(platform);

        let error = invoke(
            &state,
            "capture_screenshot",
            json!({ "display_id": 9, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }),
        )
        .expect_err("removed display");
        assert_eq!(error.code, ErrorCode::Cancelled);
    }

    #[test]
    fn read_selection_refuses_a_password_control() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::Password,
            Some("hunter2".to_owned()),
        ));
        let state = state(platform);

        let error = invoke(&state, "capture_read_selection", json!({ "auto": false }))
            .expect_err("password read");
        assert_eq!(error.code, ErrorCode::SourceUnavailable);
        assert_eq!(error.message_key.as_str(), "capture.protected_content");
    }

    #[test]
    fn read_selection_returns_editable_text() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::TextField,
            Some("hello".to_owned()),
        ));
        let state = state(platform);

        let out = invoke(&state, "capture_read_selection", json!({ "auto": false }))
            .expect("selection");
        assert_eq!(out["text"], "hello");
    }

    #[test]
    fn auto_selection_rejects_an_unknown_control() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::Unknown,
            Some("maybe secret".to_owned()),
        ));
        let state = state(platform);

        let error = invoke(&state, "capture_read_selection", json!({ "auto": true }))
            .expect_err("auto unknown");
        assert_eq!(error.code, ErrorCode::InputRequired);
    }

    #[test]
    fn bind_shortcut_conflict_keeps_the_old_binding() {
        let platform = FakePlatform::new().with_conflict("CmdOrCtrl+Shift+Z");
        let state = state(platform);

        invoke(
            &state,
            "capture_bind_shortcut",
            json!({ "action": "selection", "accelerator": "CmdOrCtrl+Shift+Y" }),
        )
        .expect("initial bind");

        let error = invoke(
            &state,
            "capture_bind_shortcut",
            json!({ "action": "selection", "accelerator": "CmdOrCtrl+Shift+Z" }),
        )
        .expect_err("conflict");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "capture.hotkey_conflict");

        let out = invoke(&state, "capture_get_state", json!({})).expect("state");
        assert_eq!(out["shortcuts"]["selection"], "CmdOrCtrl+Shift+Y");
    }

    #[test]
    fn translate_clipboard_reads_and_restores() {
        let platform = FakePlatform::new()
            .with_clipboard(0, "original", true)
            .with_copy_result(1, "copied");
        let state = state(platform);

        let out = invoke(&state, "capture_translate_clipboard", json!({})).expect("clipboard");
        assert_eq!(out["text"], "copied");
    }

    #[test]
    fn unknown_capture_command_is_refused() {
        let state = state(FakePlatform::new());
        let error = invoke(&state, "capture_not_real", json!({})).expect_err("unknown");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "command.unknown");
    }

    #[test]
    fn every_capture_command_is_registered() {
        for name in [
            "capture_get_state",
            "capture_request_permission",
            "capture_bind_shortcut",
            "capture_screenshot",
            "capture_read_selection",
            "capture_translate_clipboard",
        ] {
            assert!(
                crate::ui_registry::is_registered(name),
                "{name} missing from the frozen registry"
            );
        }
    }
}
