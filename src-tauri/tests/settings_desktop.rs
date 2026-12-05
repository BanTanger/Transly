//! T22 acceptance for instant settings that touch the desktop (P15/P17).
//!
//! These tests run the real command table over a real store and the fake
//! platform seam: a settings write registers the global shortcuts before it
//! persists, a conflict keeps both the stored value and the live binding, and a
//! batch that fails midway rolls the earlier actions back.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use tempfile::TempDir;

use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_capture::{FakePlatform, ShortcutAction};
use transly_core::{Accelerator, Settings};
use transly_runtime::engine::EngineLaunch;

fn engine_launch() -> EngineLaunch {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    EngineLaunch::new("python3").cwd(root.join("engine"))
}

fn host(platform: Arc<FakePlatform>) -> (TempDir, UiHost) {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), engine_launch())
        .with_capture(platform);
    let host = UiHost::new(Some(
        JobHost::open_hermetic(config).expect("hermetic host"),
    ));
    (root, host)
}

fn accelerator(text: &str) -> Accelerator {
    Accelerator::try_from(text).expect("accelerator")
}

fn stored(host: &UiHost) -> Settings {
    let value = invoke_checked(host, "settings_get", Some(json!({}))).expect("settings_get");
    serde_json::from_value(value).expect("settings")
}

fn write(host: &UiHost, value: &Settings) -> Result<serde_json::Value, transly_core::ApiError> {
    invoke_checked(host, "settings_set", Some(json!({ "value": value })))
}

fn live(platform: &FakePlatform) -> Vec<(ShortcutAction, String)> {
    platform.live.lock().unwrap().iter().cloned().collect()
}

#[test]
fn a_successful_write_registers_the_new_binding_and_releases_the_old_one() {
    let platform = Arc::new(FakePlatform::new());
    let (_root, host) = host(platform.clone());
    host.apply_startup_shortcuts();
    assert!(live(&platform).contains(&(
        ShortcutAction::Launcher,
        "CmdOrCtrl+Shift+Space".to_owned()
    )));

    let mut value = stored(&host);
    value.desktop.shortcuts.launcher = Some(accelerator("CmdOrCtrl+Shift+L"));
    write(&host, &value).expect("write");

    assert_eq!(stored(&host).desktop.shortcuts.launcher.as_ref().map(Accelerator::as_str), Some("CmdOrCtrl+Shift+L"));
    let bindings = live(&platform);
    assert!(bindings.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+L".to_owned())));
    assert!(!bindings.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+Space".to_owned())));
}

#[test]
fn a_conflicting_binding_keeps_the_stored_value_and_the_live_binding() {
    let platform = Arc::new(FakePlatform::new().with_conflict("CmdOrCtrl+Shift+U"));
    let (_root, host) = host(platform.clone());
    host.apply_startup_shortcuts();

    let mut value = stored(&host);
    value.desktop.shortcuts.selection = Some(accelerator("CmdOrCtrl+Shift+U"));
    let error = write(&host, &value).expect_err("conflict must be refused");

    assert_eq!(error.message_key.as_str(), "capture.hotkey_conflict");
    assert_eq!(
        stored(&host).desktop.shortcuts.selection.as_ref().map(Accelerator::as_str),
        Some("CmdOrCtrl+Shift+Y")
    );
    let bindings = live(&platform);
    assert!(bindings.contains(&(ShortcutAction::Selection, "CmdOrCtrl+Shift+Y".to_owned())));
    assert!(!bindings.contains(&(ShortcutAction::Selection, "CmdOrCtrl+Shift+U".to_owned())));
}

#[test]
fn a_batch_that_conflicts_midway_rolls_back_the_actions_it_already_rebound() {
    let platform = Arc::new(FakePlatform::new().with_conflict("CmdOrCtrl+Shift+9"));
    let (_root, host) = host(platform.clone());
    host.apply_startup_shortcuts();

    let mut value = stored(&host);
    value.desktop.shortcuts.launcher = Some(accelerator("CmdOrCtrl+Shift+K"));
    value.desktop.shortcuts.selection = Some(accelerator("CmdOrCtrl+Shift+9"));
    write(&host, &value).expect_err("the batch must fail");

    let bindings = live(&platform);
    assert!(bindings.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+Space".to_owned())));
    assert!(!bindings.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+K".to_owned())));
    assert_eq!(
        stored(&host).desktop.shortcuts.launcher.as_ref().map(Accelerator::as_str),
        Some("CmdOrCtrl+Shift+Space")
    );
}

#[test]
fn turning_the_floating_ball_off_and_on_never_touches_a_job_command() {
    let platform = Arc::new(FakePlatform::new());
    let (_root, host) = host(platform.clone());

    let mut value = stored(&host);
    assert!(!value.desktop.floating_ball.enabled);
    value.desktop.floating_ball.enabled = true;
    write(&host, &value).expect("enable");
    let mut value = stored(&host);
    value.desktop.floating_ball.enabled = false;
    write(&host, &value).expect("disable");

    // Settings is the only state the toggle owns; the capture platform saw no
    // job or window operation, and no permission prompt.
    assert!(platform.requested.lock().unwrap().is_empty());
    assert!(!stored(&host).desktop.floating_ball.enabled);
}

#[test]
fn an_invalid_setting_is_refused_before_anything_is_written_or_registered() {
    let platform = Arc::new(FakePlatform::new());
    let (_root, host) = host(platform.clone());
    host.apply_startup_shortcuts();
    let before = live(&platform);

    let mut value = stored(&host);
    // Two actions claiming one accelerator is a validation failure, not a
    // partial write.
    value.desktop.shortcuts.launcher = Some(accelerator("CmdOrCtrl+Shift+Y"));
    let error = write(&host, &value).expect_err("duplicate bindings are invalid");
    assert_eq!(error.message_key.as_str(), "settings.invalid");
    assert_eq!(live(&platform), before);
    assert_eq!(
        stored(&host).desktop.shortcuts.launcher.as_ref().map(Accelerator::as_str),
        Some("CmdOrCtrl+Shift+Space")
    );
}
