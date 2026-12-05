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

use serde::Deserialize;
use serde_json::{json, Value};

use transly_capture::{
    assist, auto_selection_allowed, plan_capture, read_selection, Capability, CaptureError,
    CapturedFrame, Display, PermissionStatus, PermissionTracker, Platform, Rect, Region,
    Screenshot, ShortcutAction, ShortcutRegistry, SystemClock,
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
}

impl CaptureState {
    pub(crate) fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            permissions: Mutex::new(PermissionTracker::new()),
            shortcuts: Mutex::new(ShortcutRegistry::new()),
        }
    }

    /// Register every binding that is free, and report the actions that could
    /// not be bound. Startup uses this: one conflicting default must leave only
    /// that action unbound, never unbind the working ones.
    pub(crate) fn apply_shortcuts_best_effort(
        &self,
        shortcuts: &transly_core::Shortcuts,
    ) -> Vec<ShortcutAction> {
        let wanted = [
            (ShortcutAction::Launcher, shortcuts.launcher.clone()),
            (ShortcutAction::Selection, shortcuts.selection.clone()),
            (ShortcutAction::Screenshot, shortcuts.screenshot.clone()),
            (ShortcutAction::Speech, shortcuts.speech.clone()),
        ];
        let mut registry = self
            .shortcuts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut conflicts = Vec::new();
        for (action, binding) in wanted {
            if registry.bind(&*self.platform, action, binding).is_err() {
                conflicts.push(action);
            }
        }
        conflicts
    }

    /// Apply the canonical Settings bindings as one transaction.
    ///
    /// Each action keeps one binding. A conflict on any action rolls back the
    /// actions already rebound in this call and returns
    /// [`CaptureError::HotkeyConflict`], so the caller can refuse the settings
    /// write and the old accelerators stay live (`20-desktop-integration.md`
    /// §4: register first, persist only after success).
    pub(crate) fn apply_shortcuts(
        &self,
        shortcuts: &transly_core::Shortcuts,
    ) -> Result<(), CaptureError> {
        let wanted = [
            (ShortcutAction::Launcher, shortcuts.launcher.clone()),
            (ShortcutAction::Selection, shortcuts.selection.clone()),
            (ShortcutAction::Screenshot, shortcuts.screenshot.clone()),
            (ShortcutAction::Speech, shortcuts.speech.clone()),
        ];
        let mut registry = self
            .shortcuts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let previous = registry.snapshot();
        for (action, binding) in &wanted {
            if let Err(error) = registry.bind(&*self.platform, *action, binding.clone()) {
                // Roll back every action this call already rebound, in reverse,
                // so a failed batch leaves exactly the old bindings registered.
                for (action, _) in wanted.iter().rev() {
                    let old = previous.get(action).cloned().flatten();
                    if registry.binding(*action) != old.as_ref() {
                        let _ = registry.bind(&*self.platform, *action, old);
                    }
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// The injected platform seam, shared with the audio recording surface
    /// (`crate::speech`) which captures through the same `Platform`.
    pub(crate) fn platform(&self) -> &Arc<dyn Platform> {
        &self.platform
    }

    /// The sticky permission tracker, so the speech surface asks the OS at most
    /// once per capability per session.
    pub(crate) fn permissions(&self) -> std::sync::MutexGuard<'_, PermissionTracker> {
        self.permissions.lock().unwrap_or_else(|poison| poison.into_inner())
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

/// The capture kinds the `desktop_start_capture` surface accepts. T12 owns the
/// visual kinds (`selection`, `screen_region`, `region_image`); the audio kinds
/// are delivered by T20 and are rejected here until then.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CaptureKind {
    Selection,
    ScreenRegion,
    RegionImage,
    SystemAudio,
    Microphone,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartCaptureArgs {
    kind: CaptureKind,
    #[serde(default)]
    options: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopCaptureArgs {
    capture_id: String,
}

/// Handle one `desktop_*` capture command. Names are the frozen command table
/// (`docs/design/20-desktop-integration.md` §2); the internal `capture_*`
/// helpers stay private.
pub(crate) fn invoke(
    state: &CaptureState,
    command: &str,
    arguments: Value,
    auto_selection_enabled: bool,
) -> Result<Value, ApiError> {
    match command {
        "desktop_get_state" => Ok(get_state(state)),
        "desktop_request_permission" => {
            let args: PermissionArgs = decode(arguments)?;
            let status = request_permission(state, args.capability)?;
            Ok(json!({ "capability": args.capability, "status": status }))
        }
        "desktop_bind_shortcut" => {
            let args: BindShortcutArgs = decode(arguments)?;
            bind_shortcut(state, args.action, args.accelerator)
        }
        "desktop_start_capture" => {
            let args: StartCaptureArgs = decode(arguments)?;
            start_capture(state, args, auto_selection_enabled)
        }
        "desktop_stop_capture" => {
            let args: StopCaptureArgs = decode(arguments)?;
            stop_capture(args.capture_id)
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

/// Dispatch one `desktop_start_capture` kind. The visual kinds are T12's;
/// the audio kinds are T20's and are refused until they are implemented.
fn start_capture(
    state: &CaptureState,
    args: StartCaptureArgs,
    auto_selection_enabled: bool,
) -> Result<Value, ApiError> {
    match args.kind {
        CaptureKind::Selection => {
            let options: SelectionArgs = decode(args.options)?;
            read_selection_command(state, options.auto, auto_selection_enabled)
        }
        CaptureKind::ScreenRegion | CaptureKind::RegionImage => {
            let options: ScreenshotArgs = decode(args.options)?;
            screenshot(state, options)
        }
        CaptureKind::SystemAudio | CaptureKind::Microphone => {
            Err(capture_error(CaptureError::Unsupported))
        }
    }
}

/// Explicit cancel (Esc). T12 captures complete synchronously, so this is an
/// idempotent acknowledgement; T20 gives `capture_id` a live, cancellable
/// meaning for audio.
fn stop_capture(capture_id: String) -> Result<Value, ApiError> {
    Ok(json!({ "capture_id": capture_id, "cancelled": true }))
}

/// The capabilities the capture surface may request: the first three of the
/// `Capability` enum. `system_audio` and `microphone` belong to T20.
fn is_capture_capability(capability: Capability) -> bool {
    matches!(
        capability,
        Capability::ScreenCapture | Capability::Accessibility | Capability::InputMonitoring
    )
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
///
/// The capture surface only ever requests the first three capabilities;
/// `system_audio` and `microphone` (T20) are refused as [`CaptureError::Unsupported`].
fn request_permission(
    state: &CaptureState,
    capability: Capability,
) -> Result<PermissionStatus, ApiError> {
    if !is_capture_capability(capability) {
        return Err(capture_error(CaptureError::Unsupported));
    }
    Ok(state
        .permissions
        .lock()
        .unwrap()
        .request(&*state.platform, capability))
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
///
/// `desktop_start_capture` reports the frame geometry; it never encodes a PNG
/// and then discards the bytes. Only the quick-result OCR stage asks for the
/// encoded frame through [`capture_region_png`].
fn screenshot(state: &CaptureState, args: ScreenshotArgs) -> Result<Value, ApiError> {
    let shot = capture_region(state, args.display_id, args.rect)?;
    Ok(json!({
        "display_id": shot.region.display_id,
        "width": shot.width,
        "height": shot.height,
    }))
}

/// Capture one region as metadata only (physical pixel size). The raw pixels
/// stay inside the platform; callers that need bytes use [`capture_region_png`].
fn capture_region(
    state: &CaptureState,
    display_id: u32,
    rect: Rect,
) -> Result<Screenshot, ApiError> {
    ensure_permission(state, Capability::ScreenCapture)?;
    let region = Region {
        display_id: transly_capture::DisplayId(display_id),
        rect,
    };
    let layout = state.platform.displays();
    let overlays = state.platform.overlays();
    let plan = plan_capture(&layout, region, &overlays).map_err(capture_error)?;
    state
        .platform
        .capture(plan.region, &plan.hide)
        .map_err(capture_error)
}

/// Capture one region as real PNG bytes for the OCR stage.
///
/// `extra` adds app-owned overlays the caller knows about (for example the
/// quick-result window) to the platform's own overlay list, so their pixels are
/// excluded from the frame. The platform hides them before capturing.
pub(crate) fn capture_region_png(
    state: &CaptureState,
    display_id: u32,
    rect: Rect,
    extra: &[transly_capture::OverlayWindow],
) -> Result<CapturedFrame, ApiError> {
    ensure_permission(state, Capability::ScreenCapture)?;
    let region = Region {
        display_id: transly_capture::DisplayId(display_id),
        rect,
    };
    let layout = state.platform.displays();
    let mut overlays = state.platform.overlays();
    overlays.extend_from_slice(extra);
    let plan = plan_capture(&layout, region, &overlays).map_err(capture_error)?;
    state
        .platform
        .capture_png(plan.region, &plan.hide)
        .map_err(capture_error)
}

/// Read the focused control's selection, refusing passwords and secure windows.
///
/// The automatic path (`auto`) additionally requires the persisted explicit
/// opt-in (`Settings.desktop.auto_selection_enabled`): a caller-supplied `auto`
/// flag is never trusted on its own.
fn read_selection_command(
    state: &CaptureState,
    auto: bool,
    auto_selection_enabled: bool,
) -> Result<Value, ApiError> {
    let text = selection_text(state, auto, auto_selection_enabled)?;
    Ok(json!({ "text": text }))
}

/// The delivered selection read, shared with the quick-result flow so both
/// surfaces apply the same password refusal and automatic-mode gate.
pub(crate) fn selection_text(
    state: &CaptureState,
    auto: bool,
    auto_selection_enabled: bool,
) -> Result<String, ApiError> {
    if auto && !auto_selection_enabled {
        return Err(capture_error(CaptureError::SelectionUnavailable));
    }
    let info = state.platform.focused_control();
    if auto && !auto_selection_allowed(&info) {
        return Err(capture_error(CaptureError::SelectionUnavailable));
    }
    read_selection(&info).map_err(capture_error)
}

/// Explicit clipboard assist. `consent` is the user's decision from the overlay;
/// without it nothing is snapshotted and no copy key is injected.
pub(crate) fn clipboard_text(
    state: &CaptureState,
    consent: bool,
) -> Result<String, ApiError> {
    if !consent {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "quick_result.consent_required",
            false,
        ));
    }
    assist(
        &*state.platform,
        &SystemClock::new(),
        std::time::Duration::from_millis(500),
    )
    .map_err(capture_error)
}

/// A capability may proceed only when granted (or not required).
fn ensure_permission(state: &CaptureState, capability: Capability) -> Result<(), ApiError> {
    let status = request_permission(state, capability)?;
    match status {
        PermissionStatus::Granted | PermissionStatus::NotRequired => Ok(()),
        PermissionStatus::Unsupported => Err(capture_error(CaptureError::Unsupported)),
        _ => Err(capture_error(CaptureError::PermissionDenied)),
    }
}

/// Map a capture failure to a frozen [`ApiError`]. `message_key` carries the
/// transport-level classification so the WebView can localize the behaviour.
pub(crate) fn capture_error(error: CaptureError) -> ApiError {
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
        ControlInfo, ControlKind, Display, DisplayId, DisplayLayout, FakePlatform, PermissionTracker,
        Rect,
    };

    fn state(platform: FakePlatform) -> CaptureState {
        CaptureState {
            platform: Arc::new(platform),
            permissions: Mutex::new(PermissionTracker::new()),
            shortcuts: Mutex::new(ShortcutRegistry::new()),
        }
    }

    /// The shipped command layer with the persisted auto-selection opt-in off.
    fn invoke(state: &CaptureState, command: &str, arguments: Value) -> Result<Value, ApiError> {
        super::invoke(state, command, arguments, false)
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

        let out = invoke(&state, "desktop_get_state", json!({})).expect("get_state");
        assert_eq!(out["displays"].as_array().expect("displays").len(), 1);
        assert_eq!(out["displays"][0]["bounds"]["width"], 2560);
        assert_eq!(out["permissions"]["screen_capture"], "granted");
        assert_eq!(out["permissions"]["accessibility"], "unknown");
        // Nothing bound yet: every action reports null.
        assert!(out["shortcuts"]["selection"].is_null());
    }

    #[test]
    fn start_capture_screen_region_after_permission() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![primary()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Unknown)
            .with_permission_request(Capability::ScreenCapture, PermissionStatus::Granted);
        let state = state(platform);

        let out = invoke(
            &state,
            "desktop_start_capture",
            json!({
                "kind": "screen_region",
                "options": { "display_id": 0, "rect": { "x": 10, "y": 20, "width": 100, "height": 50 } }
            }),
        )
        .expect("screenshot");
        assert_eq!(out["width"], 100);
        assert_eq!(out["height"], 50);
        assert_eq!(out["display_id"], 0);
    }

    #[test]
    fn start_capture_denied_permission_is_permission_denied() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![primary()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Denied);
        let state = state(platform);

        let error = invoke(
            &state,
            "desktop_start_capture",
            json!({
                "kind": "screen_region",
                "options": { "display_id": 0, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }
            }),
        )
        .expect_err("denied screenshot");
        assert_eq!(error.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn start_capture_on_a_removed_display_cancels() {
        let platform = FakePlatform::new()
            .with_permission(Capability::ScreenCapture, PermissionStatus::Granted);
        let state = state(platform);

        let error = invoke(
            &state,
            "desktop_start_capture",
            json!({
                "kind": "screen_region",
                "options": { "display_id": 9, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }
            }),
        )
        .expect_err("removed display");
        assert_eq!(error.code, ErrorCode::Cancelled);
    }

    #[test]
    fn start_capture_selection_refuses_a_password_control() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::Password,
            Some("hunter2".to_owned()),
        ));
        let state = state(platform);

        let error = invoke(
            &state,
            "desktop_start_capture",
            json!({ "kind": "selection", "options": { "auto": false } }),
        )
        .expect_err("password read");
        assert_eq!(error.code, ErrorCode::SourceUnavailable);
        assert_eq!(error.message_key.as_str(), "capture.protected_content");
    }

    #[test]
    fn start_capture_selection_returns_editable_text() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::TextField,
            Some("hello".to_owned()),
        ));
        let state = state(platform);

        let out = invoke(
            &state,
            "desktop_start_capture",
            json!({ "kind": "selection", "options": { "auto": false } }),
        )
        .expect("selection");
        assert_eq!(out["text"], "hello");
    }

    #[test]
    fn auto_selection_requires_the_persisted_opt_in() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::TextField,
            Some("hello".to_owned()),
        ));
        let state = state(platform);

        // The caller's `auto` flag alone is not enough: the persisted
        // `Settings.desktop.auto_selection_enabled` must be on.
        let error = invoke(
            &state,
            "desktop_start_capture",
            json!({ "kind": "selection", "options": { "auto": true } }),
        )
        .expect_err("auto without opt-in");
        assert_eq!(error.code, ErrorCode::InputRequired);

        // With the explicit opt-in recorded, the same auto read succeeds.
        let out = super::invoke(
            &state,
            "desktop_start_capture",
            json!({ "kind": "selection", "options": { "auto": true } }),
            true,
        )
        .expect("auto with opt-in");
        assert_eq!(out["text"], "hello");
    }

    #[test]
    fn auto_selection_rejects_an_unknown_control() {
        let platform = FakePlatform::new().with_control(ControlInfo::new(
            ControlKind::Unknown,
            Some("maybe secret".to_owned()),
        ));
        let state = state(platform);

        let error = super::invoke(
            &state,
            "desktop_start_capture",
            json!({ "kind": "selection", "options": { "auto": true } }),
            true,
        )
        .expect_err("auto unknown");
        assert_eq!(error.code, ErrorCode::InputRequired);
    }

    #[test]
    fn request_permission_rejects_unsupported_capabilities() {
        let platform = FakePlatform::new();
        let state = state(platform);

        for capability in ["system_audio", "microphone"] {
            let error = invoke(
                &state,
                "desktop_request_permission",
                json!({ "capability": capability }),
            )
            .expect_err("unsupported capability");
            assert_eq!(error.code, ErrorCode::PermissionDenied, "{capability}");
            assert_eq!(error.message_key.as_str(), "capture.unsupported");
        }
    }

    #[test]
    fn bind_shortcut_conflict_keeps_the_old_binding() {
        let platform = FakePlatform::new().with_conflict("CmdOrCtrl+Shift+Z");
        let state = state(platform);

        invoke(
            &state,
            "desktop_bind_shortcut",
            json!({ "action": "selection", "accelerator": "CmdOrCtrl+Shift+Y" }),
        )
        .expect("initial bind");

        let error = invoke(
            &state,
            "desktop_bind_shortcut",
            json!({ "action": "selection", "accelerator": "CmdOrCtrl+Shift+Z" }),
        )
        .expect_err("conflict");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "capture.hotkey_conflict");

        let out = invoke(&state, "desktop_get_state", json!({})).expect("state");
        assert_eq!(out["shortcuts"]["selection"], "CmdOrCtrl+Shift+Y");
    }

    #[test]
    fn stop_capture_acknowledges_the_cancel() {
        let state = state(FakePlatform::new());
        let out = invoke(&state, "desktop_stop_capture", json!({ "capture_id": "c1" }))
            .expect("stop capture");
        assert_eq!(out["capture_id"], "c1");
        assert_eq!(out["cancelled"], true);
    }

    #[test]
    fn unknown_capture_command_is_refused() {
        let state = state(FakePlatform::new());
        let error = invoke(&state, "desktop_not_real", json!({})).expect_err("unknown");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "command.unknown");
    }

    #[test]
    fn every_capture_command_is_registered() {
        for name in [
            "desktop_get_state",
            "desktop_request_permission",
            "desktop_bind_shortcut",
            "desktop_start_capture",
            "desktop_stop_capture",
        ] {
            assert!(
                crate::ui_registry::is_registered(name),
                "{name} missing from the frozen registry"
            );
        }
    }
}
