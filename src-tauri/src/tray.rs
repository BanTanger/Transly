//! Tray icon and menu (T22).
//!
//! The tray is the resident entry that stays usable when the engine failed
//! (`docs/design/20-desktop-integration.md` §4): every menu action below is a
//! window or store operation, never a Job or engine call. The menu is built
//! from a fixed table so a test can assert the hide/quit entries without an
//! operating system tray:
//!
//! - left click on the icon shows the launcher; right click opens the menu;
//! - the menu always carries「显示启动器」and「退出 Transly」;
//! - a tray that failed to build is recorded in [`TrayState`], and the window
//!   close handler then exits instead of hiding, so the app can never run with
//!   no visible entry.

use serde_json::{json, Value};
use tauri::menu::{ContextMenu, Menu, MenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use crate::desktop_windows;
use crate::quick_result;
use crate::ui_dispatch::UiHost;

/// Menu identifier for one tray action. The value is also the stable id the
/// menu builder registers, so the mapping is the single source of truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowLauncher,
    TranslateClipboard,
    Preferences,
    ToggleFloatingBall,
    About,
    Quit,
}

/// Actions in menu order. Labels are product copy, ids are protocol values.
pub const MENU: &[(TrayAction, &str, &str)] = &[
    (TrayAction::ShowLauncher, "show-launcher", "显示启动器"),
    (TrayAction::TranslateClipboard, "translate-clipboard", "翻译剪贴板"),
    (TrayAction::Preferences, "preferences", "设置…"),
    (TrayAction::ToggleFloatingBall, "toggle-floating-ball", "显示 / 隐藏悬浮球"),
    (TrayAction::About, "about", "关于 Transly"),
    (TrayAction::Quit, "quit", "退出 Transly"),
];

/// Resolve a menu id to its action. Unknown ids are ignored, never guessed.
pub fn action_for_id(id: &str) -> Option<TrayAction> {
    MENU.iter()
        .find(|(_, menu_id, _)| *menu_id == id)
        .map(|(action, _, _)| *action)
}

/// Whether the tray is usable this session. Managed by the app; the close
/// handler reads it, and the preferences surface can show the entry state.
#[derive(Clone, Debug)]
pub struct TrayState {
    available: bool,
    message_key: Option<&'static str>,
}

impl TrayState {
    pub fn available() -> Self {
        Self {
            available: true,
            message_key: None,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            available: false,
            message_key: Some("desktop.tray_unavailable"),
        }
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn message_key(&self) -> Option<&'static str> {
        self.message_key
    }
}

/// Install the tray and register the one resident menu-event handler.
///
/// The handler is global so the tray menu and the floating-ball context menu
/// share it: both are built from [`MENU`], and a menu event carries only the
/// item id, so one dispatcher serves both surfaces without a second copy.
/// A tray that failed to build is recorded as unavailable, but the global
/// handler still installs so a ball context menu (which is a window operation,
/// not a tray operation) keeps working.
pub fn install<R: Runtime>(app: &AppHandle<R>) -> TrayState {
    let tray = match build(app) {
        Ok(()) => TrayState::available(),
        Err(error) => {
            eprintln!("transly-app warn tray_unavailable {error}");
            TrayState::unavailable()
        }
    };
    app.on_menu_event(|app, event| {
        if let Some(action) = action_for_id(event.id().0.as_str()) {
            handle(app, action);
        }
    });
    tray
}

/// Build the one resident menu from [`MENU`], shared by the tray and the
/// floating-ball right-click.
fn build_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let mut menu = MenuBuilder::new(app);
    for (_, id, label) in MENU {
        menu = menu.text(*id, *label);
    }
    menu.build()
}

/// Show the resident menu as a context menu on the floating ball. The menu is
/// the same table the tray uses; only the host window differs.
pub fn popup_ball_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let webview_window = app
        .get_webview_window(desktop_windows::FLOATING_BALL_LABEL)
        .ok_or(tauri::Error::WindowNotFound)?;
    let window = webview_window.as_ref().window();
    build_menu(app)?.popup(window)
}

fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let menu = build_menu(app)?;
    let tray = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("Transly")
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = desktop_windows::show_launcher(tray.app_handle());
            }
        });
    // macOS draws the glyph as a template (system tint); other platforms keep
    // the colour pixels. Both need a real RGBA image, never a missing asset.
    let icon = glyph();
    let tray = if cfg!(target_os = "macos") {
        tray.icon_templated(icon)
    } else {
        tray.icon(icon)
    };
    tray.build(app)?;
    Ok(())
}

/// A tiny monochrome "T" glyph, so the tray needs no bundled asset and the
/// bytes are deterministic for a headless test.
fn glyph() -> tauri::image::Image<'static> {
    const SIZE: u32 = 22;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let bar = (3..19).contains(&y) && (5..17).contains(&x) && (y < 6 || (9..13).contains(&x));
            if bar {
                let offset = ((y * SIZE + x) * 4) as usize;
                rgba[offset] = 0;
                rgba[offset + 1] = 0;
                rgba[offset + 2] = 0;
                rgba[offset + 3] = 255;
            }
        }
    }
    tauri::image::Image::new_owned(rgba, SIZE, SIZE)
}

/// Run a menu action. Each branch is a resident operation; none starts or
/// cancels a Job.
fn handle<R: Runtime>(app: &AppHandle<R>, action: TrayAction) {
    if action != TrayAction::Quit
        && app.state::<UiHost>().status() != crate::ui_dispatch::HostStatus::Ready
    {
        let _ = desktop_windows::show_launcher(app);
        return;
    }
    match action {
        TrayAction::ShowLauncher => {
            let _ = desktop_windows::show_launcher(app);
        }
        TrayAction::TranslateClipboard => {
            // The clipboard read needs the user's consent, so the tray only
            // opens the overlay; the overlay owns the consent decision.
            on_worker(app, |app| {
                let _ = quick_result::open(app);
            });
        }
        TrayAction::Preferences => {
            on_worker(app, |app| {
                let _ = desktop_windows::open(app);
            });
        }
        TrayAction::ToggleFloatingBall => on_worker(app, toggle_floating_ball),
        TrayAction::About => emit_to_launcher(app, "about"),
        TrayAction::Quit => app.exit(0),
    }
}

/// Menu events arrive on the event-loop thread, and building a WebView2 window
/// there deadlocks (`WebviewWindowBuilder::new` docs, wry#583): the tray's
/// Preferences and Translate entries would hang the whole app on Windows. Run
/// every action that may create a window on a worker thread instead, where wry
/// marshals the creation back to the event loop.
fn on_worker<R: Runtime>(
    app: &AppHandle<R>,
    action: impl FnOnce(&AppHandle<R>) + Send + 'static,
) {
    let app = app.clone();
    std::thread::spawn(move || action(&app));
}

fn toggle_floating_ball<R: Runtime>(app: &AppHandle<R>) {
    let Some(state) = app.try_state::<UiHost>() else {
        return;
    };
    let Some(mut settings) = state.settings_snapshot() else {
        emit_to_launcher(app, "settings_unavailable");
        return;
    };
    settings.desktop.floating_ball.enabled = !settings.desktop.floating_ball.enabled;
    let enabled = settings.desktop.floating_ball.enabled;
    let position = (settings.desktop.floating_ball.x, settings.desktop.floating_ball.y);
    if let Err(error) = state.replace_settings(settings) {
        eprintln!(
            "transly-app warn floating_ball_toggle code={:?}",
            error.code
        );
        return;
    }
    if let Err(error) = desktop_windows::sync_floating_ball(app, enabled, position) {
        eprintln!("transly-app warn floating_ball_window {error}");
    }
}

fn emit_to_launcher<R: Runtime>(app: &AppHandle<R>, action: &str) {
    if let Some(window) = app.get_webview_window(desktop_windows::LAUNCHER_LABEL) {
        let _ = window.emit("transly://desktop", json!({ "action": action }));
    }
}

/// Transport entry: whether this session has a usable tray. The preferences
/// desktop view renders the remedy when it is false.
#[tauri::command]
pub fn tray_status(state: State<'_, TrayState>) -> Value {
    json!({
        "schema_version": 1,
        "ok": true,
        "data": {
            "available": state.is_available(),
            "message_key": state.message_key(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_carries_the_hide_and_quit_entries() {
        let ids: Vec<&str> = MENU.iter().map(|(_, id, _)| *id).collect();
        assert!(ids.contains(&"show-launcher"));
        assert!(ids.contains(&"quit"));
        assert!(ids.contains(&"toggle-floating-ball"));
        // Every id maps back to the action that built it, and only known ids
        // do: an unknown menu event must not trigger an action.
        for (action, id, _) in MENU {
            assert_eq!(action_for_id(id), Some(*action));
        }
        assert_eq!(action_for_id("no-such-item"), None);
    }

    #[test]
    fn a_failed_tray_is_recorded_and_never_looks_available() {
        let failed = TrayState::unavailable();
        assert!(!failed.is_available());
        assert_eq!(failed.message_key(), Some("desktop.tray_unavailable"));
        assert!(TrayState::available().is_available());
    }

    #[test]
    fn every_menu_entry_has_a_unique_id_and_a_label() {
        let mut seen = std::collections::BTreeSet::new();
        for (_, id, label) in MENU {
            assert!(seen.insert(*id), "duplicate tray id {id}");
            assert!(!label.is_empty());
        }
        assert_eq!(seen.len(), MENU.len());
    }

    #[test]
    fn the_glyph_is_a_real_rgba_bitmap() {
        let icon = glyph();
        let (width, height) = (icon.width(), icon.height());
        assert_eq!((width, height), (22, 22));
        // At least one opaque pixel: a fully transparent icon would render as
        // an invisible tray entry.
        let raw = icon.rgba();
        assert!(raw.chunks_exact(4).any(|pixel| pixel[3] == 255));
    }
}
