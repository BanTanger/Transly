//! Desktop window creation and resident-entry behavior (T22).
//!
//! The preferences window is a real WebviewWindow, not an in-page overlay:
//! `docs/ui/components.md` §7 fixes it at 720x520 floating over the launcher.
//! Reopening focuses the existing window instead of stacking duplicates.
//!
//! The floating ball is a second, default-off window. It is always on top,
//! keeps a single click target, and is content-protected so the operating
//! system's screen capture cannot include it (`20-desktop-integration.md` §4).
//! Disabling it destroys only that window: jobs, permissions and the tray are
//! untouched.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime, State, WebviewUrl, WebviewWindowBuilder};

use crate::ui_dispatch::UiHost;

pub const PREFERENCES_LABEL: &str = "preferences";
pub const LAUNCHER_LABEL: &str = "launcher";
pub const FLOATING_BALL_LABEL: &str = "floating-ball";

/// The preferences window contract (`docs/ui/components.md` §7): a 720×520
/// floating panel with a 14 px radius over `--panel`. Kept as data so the
/// window builder and the tests read the same values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreferencesSpec {
    pub width: u32,
    pub height: u32,
    pub radius: u32,
}

pub fn preferences_spec() -> PreferencesSpec {
    PreferencesSpec {
        width: 720,
        height: 520,
        radius: 14,
    }
}

/// The floating-ball window contract. Kept as data so the OS builder and the
/// tests read the same values; a hard-coded width in two places would drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FloatingBallSpec {
    pub width: u32,
    pub height: u32,
    pub always_on_top: bool,
    pub skip_taskbar: bool,
    pub content_protected: bool,
    pub resizable: bool,
    pub decorations: bool,
    pub transparent: bool,
}

/// A 56 px ball with no chrome. `content_protected` is the screenshot
/// exclusion: macOS sets `NSWindowSharingNone`, so captures never contain it.
pub fn floating_ball_spec() -> FloatingBallSpec {
    FloatingBallSpec {
        width: 56,
        height: 56,
        always_on_top: true,
        skip_taskbar: true,
        content_protected: true,
        resizable: false,
        decorations: false,
        transparent: true,
    }
}

/// What a launcher close does. A usable tray means the app can keep running
/// hidden; a failed tray means closing must exit, because no other entry would
/// remain to quit it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseBehavior {
    Hide,
    Exit,
}

pub fn close_behavior(tray_available: bool) -> CloseBehavior {
    if tray_available {
        CloseBehavior::Hide
    } else {
        CloseBehavior::Exit
    }
}

/// Open (or focus) the preferences window.
pub fn open<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(PREFERENCES_LABEL) {
        let _ = window.set_focus();
        return Ok(());
    }
    let spec = preferences_spec();
    WebviewWindowBuilder::new(
        app,
        PREFERENCES_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("Preferences")
    .inner_size(spec.width as f64, spec.height as f64)
    .min_inner_size(spec.width as f64, spec.height as f64)
    .resizable(false)
    // Centered on the primary monitor, which is where the centered launcher
    // lives, so the panel floats over the launcher rather than occupying it.
    .center()
    .build()
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// Show and focus the launcher. Used by the tray and by the floating ball.
pub fn show_launcher<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window(LAUNCHER_LABEL)
        .ok_or_else(|| "launcher window is not mounted".to_owned())?;
    window.show().map_err(|error| error.to_string())?;
    let _ = window.unminimize();
    window.set_focus().map_err(|error| error.to_string())
}

/// Hide the launcher without touching a running Job.
pub fn hide_launcher<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window(LAUNCHER_LABEL)
        .ok_or_else(|| "launcher window is not mounted".to_owned())?;
    window.hide().map_err(|error| error.to_string())
}

/// Whether the one-time close explanation has been emitted this session.
static CLOSE_HINT_SENT: AtomicBool = AtomicBool::new(false);

/// Take the one-time "still running in the tray" hint. `true` only on the first
/// close of this process, so the explanation never repeats.
pub fn take_close_hint() -> bool {
    !CLOSE_HINT_SENT.swap(true, Ordering::SeqCst)
}

/// Create or destroy the floating ball to match the canonical setting.
///
/// `position` is the normalized workspace position stored in Settings; `None`
/// places the ball at the bottom-right of the primary monitor.
pub fn sync_floating_ball<R: Runtime>(
    app: &AppHandle<R>,
    enabled: bool,
    position: (Option<f64>, Option<f64>),
) -> Result<(), String> {
    if !enabled {
        if let Some(window) = app.get_webview_window(FLOATING_BALL_LABEL) {
            window.close().map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    if let Some(window) = app.get_webview_window(FLOATING_BALL_LABEL) {
        let _ = window.show();
        return Ok(());
    }
    let spec = floating_ball_spec();
    let (x, y) = ball_position(app, position);
    WebviewWindowBuilder::new(
        app,
        FLOATING_BALL_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("Transly Ball")
    .inner_size(spec.width as f64, spec.height as f64)
    .resizable(spec.resizable)
    .decorations(spec.decorations)
    .transparent(spec.transparent)
    .always_on_top(spec.always_on_top)
    .skip_taskbar(spec.skip_taskbar)
    .content_protected(spec.content_protected)
    .focused(false)
    .position(x, y)
    .build()
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The primary monitor's logical origin and size, or a fixed fallback for a
/// headless run (the same fallback the unit tests assert against).
fn primary_frame<R: Runtime>(app: &AppHandle<R>) -> ((f64, f64), (f64, f64)) {
    let Some(monitor) = app.primary_monitor().ok().flatten() else {
        return ((0.0, 0.0), (1440.0, 900.0));
    };
    let scale = monitor.scale_factor().max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let size = monitor.size().to_logical::<f64>(scale);
    let origin = monitor.position().to_logical::<f64>(scale);
    ((origin.x, origin.y), (size.width, size.height))
}

/// Bottom-right of the primary monitor, or the saved normalized position.
///
/// The stored `(x, y)` are normalized to the display work area, so the restore
/// is the inverse of [`normalize_ball_position`]: `origin + normalized * (size
/// - ball)`. The origin is included so a display placed at a negative origin
/// still restores onto the visible area.
fn ball_position<R: Runtime>(
    app: &AppHandle<R>,
    position: (Option<f64>, Option<f64>),
) -> (f64, f64) {
    let ((origin_x, origin_y), (width, height)) = primary_frame(app);
    let spec = floating_ball_spec();
    let margin = 24.0;
    let max_x = origin_x + (width - spec.width as f64).max(0.0);
    let max_y = origin_y + (height - spec.height as f64).max(0.0);
    match position {
        (Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => (
            (origin_x + x * (width - spec.width as f64)).clamp(origin_x, max_x),
            (origin_y + y * (height - spec.height as f64)).clamp(origin_y, max_y),
        ),
        _ => (
            (origin_x + width - spec.width as f64 - margin).max(origin_x),
            (origin_y + height - spec.height as f64 - margin).max(origin_y),
        ),
    }
}

/// Normalize a moved ball's logical top-left back to the stored `[0, 1]`
/// workspace coordinates, against a display's logical origin and size. `None`
/// when the display cannot host the ball (it is smaller than the ball).
pub fn normalize_ball_position(
    position: (f64, f64),
    monitor_origin: (f64, f64),
    monitor_size: (f64, f64),
    ball_size: (f64, f64),
) -> Option<(f64, f64)> {
    let width = monitor_size.0 - ball_size.0;
    let height = monitor_size.1 - ball_size.1;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((
        ((position.0 - monitor_origin.0) / width).clamp(0.0, 1.0),
        ((position.1 - monitor_origin.1) / height).clamp(0.0, 1.0),
    ))
}

/// Re-read the canonical Settings and apply the desktop windows. The
/// preferences surface calls this after an instant-settings write; the app
/// calls it once at startup, so a saved ball reappears without a toggle.
///
/// `async` for the reason [`open_preferences`] gives: this command may build
/// the floating-ball window, and a window built on the event-loop thread
/// deadlocks WebView2 on Windows.
#[tauri::command]
pub async fn desktop_sync(app: AppHandle) -> Value {
    let state = app.state::<UiHost>();
    let Some(settings) = state.settings_snapshot() else {
        return json!({
            "schema_version": 1,
            "ok": false,
            "error": {
                "code": "INTERNAL_ERROR",
                "message_key": "error.host_unavailable",
                "retryable": true,
            },
        });
    };
    let ball = &settings.desktop.floating_ball;
    match sync_floating_ball(&app, ball.enabled, (ball.x, ball.y)) {
        Ok(()) => json!({
            "schema_version": 1,
            "ok": true,
            "data": {
                "floating_ball": ball.enabled,
                "auto_selection": settings.desktop.auto_selection_enabled,
            },
        }),
        Err(error) => {
            eprintln!("transly-app warn floating_ball_sync {error}");
            json!({
                "schema_version": 1,
                "ok": false,
                "error": {
                    "code": "INTERNAL_ERROR",
                    "message_key": "desktop.floating_ball_unavailable",
                    "retryable": true,
                },
            })
        }
    }
}

/// The macOS privacy panes the capture surface can send the user to. The URL
/// is fixed per pane; no WebView-supplied path or URL is accepted.
pub fn privacy_pane_url(pane: &str) -> Option<&'static str> {
    match pane {
        "screen" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"),
        "accessibility" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        "microphone" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
        }
        "input" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
        }
        _ => None,
    }
}

/// Open the matching System Settings privacy pane. The remedy for a denied
/// permission must lead somewhere executable, not print a dead instruction.
#[tauri::command]
pub fn desktop_open_privacy(pane: String) -> Value {
    let Some(url) = privacy_pane_url(&pane) else {
        return json!({
            "schema_version": 1,
            "ok": false,
            "error": {
                "code": "INVALID_ARGUMENT",
                "message_key": "desktop.unknown_pane",
                "retryable": false,
            },
        });
    };
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("open").arg(url).spawn() {
            Ok(_) => return json!({ "schema_version": 1, "ok": true, "data": null }),
            Err(error) => eprintln!("transly-app warn privacy_pane {error}"),
        }
    }
    json!({
        "schema_version": 1,
        "ok": false,
        "error": {
            "code": "PERMISSION_DENIED",
            "message_key": "desktop.privacy_pane_unavailable",
            "retryable": true,
        },
    })
}

/// Show the launcher from the tray or the floating ball.
#[tauri::command]
pub fn desktop_show_launcher(app: AppHandle) -> Value {
    match show_launcher(&app) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(_) => json!({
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

/// Open the resident tray menu as a context menu on the floating ball. The
/// menu reuses the tray's table, so the actions are the same window/store
/// operations; only the host surface differs.
#[tauri::command]
pub fn desktop_show_ball_menu(app: AppHandle) -> Value {
    match crate::tray::popup_ball_menu(&app) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(_) => json!({
            "schema_version": 1,
            "ok": false,
            "error": {
                "code": "INTERNAL_ERROR",
                "message_key": "error.menu_unavailable",
                "retryable": true,
            },
        }),
    }
}

/// Persist the floating ball's current position, normalized to the display
/// work area. Called after a drag ends; the next restore places the ball on
/// the same spot. A rejected write changes nothing (the live window stays
/// where the OS put it, but the canonical position is not advanced).
#[tauri::command]
pub fn desktop_save_ball_position(app: AppHandle, state: State<'_, UiHost>) -> Value {
    let fail = |message_key: &'static str| {
        json!({
            "schema_version": 1,
            "ok": false,
            "error": {
                "code": "INTERNAL_ERROR",
                "message_key": message_key,
                "retryable": true,
            },
        })
    };
    let Some(window) = app.get_webview_window(FLOATING_BALL_LABEL) else {
        return fail("error.window_missing");
    };
    let scale = window.scale_factor().unwrap_or(1.0).max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let Ok(position) = window.outer_position() else {
        return fail("error.window_position");
    };
    let logical = position.to_logical::<f64>(scale);
    let ((origin_x, origin_y), (width, height)) = primary_frame(&app);
    let spec = floating_ball_spec();
    let Some((x, y)) = normalize_ball_position(
        (logical.x, logical.y),
        (origin_x, origin_y),
        (width, height),
        (spec.width as f64, spec.height as f64),
    ) else {
        return fail("error.ball_position");
    };
    let Some(mut settings) = state.settings_snapshot() else {
        return fail("error.host_unavailable");
    };
    settings.desktop.floating_ball.x = Some(x);
    settings.desktop.floating_ball.y = Some(y);
    match state.replace_settings(settings) {
        Ok(_) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(error) => {
            eprintln!("transly-app warn ball_position_save {:?}", error.code);
            fail("settings.write_failed")
        }
    }
}

/// Transport entry. Every reply is the §2.9 envelope so the WebView adapter
/// keeps one code path.
///
/// `async` is load-bearing: Tauri runs an async command on its own runtime
/// thread, while a synchronous command runs on the event-loop thread. wry's
/// WebView2 creation deadlocks when a window is built on the event-loop thread
/// from inside a command (see the `WebviewWindowBuilder::new` docs and
/// wry#583), and the wedged thread then never answers any further IPC either,
/// so on Windows the Preferences window stuck on its loading state.
#[tauri::command]
pub async fn open_preferences(app: AppHandle) -> Value {
    match open(&app) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(_) => json!({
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_working_tray_hides_on_close_and_a_failed_tray_exits() {
        assert_eq!(close_behavior(true), CloseBehavior::Hide);
        assert_eq!(close_behavior(false), CloseBehavior::Exit);
    }

    #[test]
    fn the_preferences_window_matches_the_floating_panel_contract() {
        let spec = preferences_spec();
        assert_eq!((spec.width, spec.height), (720, 520));
        assert_eq!(spec.radius, 14, "the panel radius matches components.md §7");
    }

    #[test]
    fn the_floating_ball_is_screenshot_protected_and_default_sized() {
        let spec = floating_ball_spec();
        assert_eq!((spec.width, spec.height), (56, 56));
        assert!(spec.content_protected, "captures must exclude the ball");
        assert!(spec.always_on_top);
        assert!(spec.skip_taskbar);
        assert!(!spec.decorations);
        assert!(!spec.resizable);
    }

    #[test]
    fn the_floating_ball_exclusion_rests_on_content_protection() {
        // The ball is a Tauri window with `content_protected`, so the OS blanks
        // it from any screen capture (`NSWindowSharingNone`). The capture
        // crate's `overlays()` list is for non-protected overlays only and
        // stays empty, because the capture crate never holds a Tauri window
        // handle. Real exclusion is therefore NOT VERIFIED on a device; this
        // test pins the mechanism the exclusion rests on.
        let spec = floating_ball_spec();
        assert!(spec.content_protected, "captures must exclude the ball");
        assert_eq!(spec.transparent, true);
    }

    #[test]
    fn a_non_protected_overlay_is_hidden_by_the_capture_plan() {
        // The plan seam (owned and already covered by `transly_capture`) still
        // hides a non-protected overlay that intersects the region. Kept here
        // only to document that the ball does *not* rely on this path.
        use transly_capture::{plan_capture, Display, DisplayId, DisplayLayout, OverlayId, OverlayWindow, Rect, Region};
        let display = Display {
            id: DisplayId(1),
            bounds: Rect::new(0, 0, 1440, 900),
            scale: 1.0,
            primary: true,
        };
        let layout = DisplayLayout::new(vec![display]);
        let overlay = OverlayWindow {
            id: OverlayId(7),
            bounds: Rect::new(1000, 800, 56, 56),
        };
        let region = Region {
            display_id: DisplayId(1),
            rect: Rect::new(900, 700, 300, 200),
        };
        let plan = plan_capture(&layout, region, &[overlay]).expect("plan");
        assert_eq!(plan.hide, vec![OverlayId(7)]);
    }

    #[test]
    fn every_privacy_pane_maps_to_a_fixed_system_url_and_unknown_panes_refuse() {
        for pane in ["screen", "accessibility", "microphone", "input"] {
            let url = privacy_pane_url(pane).expect(pane);
            assert!(url.starts_with("x-apple.systempreferences:"));
        }
        assert_eq!(privacy_pane_url("../../etc/passwd"), None);
        assert_eq!(privacy_pane_url(""), None);
    }

    #[test]
    fn the_close_hint_is_emitted_only_once_per_process() {
        // The static is process-wide; this test owns the first call.
        assert!(take_close_hint());
        assert!(!take_close_hint());
    }

    #[test]
    fn a_moved_ball_normalizes_back_to_the_same_workspace_point() {
        let spec = floating_ball_spec();
        let ball = (spec.width as f64, spec.height as f64);
        let origin = (-2560.0, 0.0);
        let size = (2560.0, 1440.0);
        // A logical top-left placed anywhere on a non-zero-origin display.
        let placed = (origin.0 + 300.0, origin.1 + 500.0);
        let (x, y) = normalize_ball_position(placed, origin, size, ball).expect("normalizes");
        assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
        // Inverse of `ball_position`: origin + normalized * (size - ball).
        let restored_x = origin.0 + x * (size.0 - ball.0);
        let restored_y = origin.1 + y * (size.1 - ball.1);
        assert!((restored_x - placed.0).abs() < 0.5);
        assert!((restored_y - placed.1).abs() < 0.5);
    }

    #[test]
    fn a_display_smaller_than_the_ball_cannot_host_it() {
        let spec = floating_ball_spec();
        assert_eq!(
            normalize_ball_position(
                (0.0, 0.0),
                (0.0, 0.0),
                (spec.width as f64 - 1.0, spec.height as f64),
                (spec.width as f64, spec.height as f64),
            ),
            None
        );
    }
}
