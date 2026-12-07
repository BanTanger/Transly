//! T22 settings write atomicity (F1).
//!
//! A `settings_set` binds the new global shortcuts to the OS and then writes
//! the row. The store can still refuse a value the field-level validation
//! accepted (a quality override naming a missing provider profile), so the
//! write must roll the live binding back: a failed write leaves both the OS
//! registration and the stored row exactly as they were.
//!
//! Hermetic: no engine process is started; the capture platform is a
//! [`transly_capture::FakePlatform`] whose live binding set is observable.

use std::sync::Arc;

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_capture::{FakePlatform, ShortcutAction};
use transly_core::{Accelerator, Id, Settings};
use transly_runtime::engine::EngineLaunch;

fn accelerator(binding: &str) -> Accelerator {
    Accelerator::try_from(binding).expect("accelerator")
}

fn id(value: &str) -> Id {
    Id::try_from(value.to_owned()).expect("uuid v7")
}

fn baseline_settings() -> Settings {
    let mut settings = Settings::default();
    settings.desktop.shortcuts.launcher = Some(accelerator("CmdOrCtrl+Shift+K"));
    settings.desktop.shortcuts.selection = Some(accelerator("CmdOrCtrl+Shift+U"));
    settings
}

fn host(platform: Arc<FakePlatform>) -> (tempfile::TempDir, UiHost) {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_capture(platform);
    let host = JobHost::open_hermetic(config).expect("hermetic job host");
    (root, UiHost::new(Some(host)))
}

#[test]
fn a_failed_write_rolls_back_both_the_live_and_the_stored_bindings() {
    let platform = Arc::new(FakePlatform::new());
    let (_root, ui) = host(platform.clone());

    // Establish a baseline binding that persists.
    let baseline = baseline_settings();
    invoke_checked(
        &ui,
        "settings_set",
        Some(json!({ "value": baseline })),
    )
    .expect("baseline settings_set");

    // A value that changes the shortcut AND names a missing quality override:
    // it passes field validation but the store refuses the profile reference.
    let missing = id("019ba100-0000-7000-8000-0000000000ff");
    let mut attempted = baseline_settings();
    attempted.desktop.shortcuts.launcher = Some(accelerator("CmdOrCtrl+Shift+L"));
    attempted.quality_overrides.fast = Some(missing);

    let error = invoke_checked(
        &ui,
        "settings_set",
        Some(json!({ "value": attempted })),
    )
    .expect_err("the store refuses the missing profile");

    assert!(
        error.message_key.as_str() != "command.unknown",
        "the refusal is a store error, not an unrouted command"
    );

    // Stored row: the previous binding and an empty override survive.
    let stored_value = invoke_checked(&ui, "settings_get", Some(json!({})))
        .expect("settings_get returns the canonical row");
    let stored: Settings =
        serde_json::from_value(stored_value).expect("settings_get data is Settings");
    assert_eq!(
        stored.desktop.shortcuts.launcher,
        Some(accelerator("CmdOrCtrl+Shift+K"))
    );
    assert_eq!(stored.quality_overrides.fast, None);

    // Live registration: the new binding was rolled back to the baseline.
    let live = platform.live.lock().expect("live bindings");
    assert!(
        live.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+K".to_owned())),
        "the baseline binding stays registered"
    );
    assert!(
        !live.contains(&(ShortcutAction::Launcher, "CmdOrCtrl+Shift+L".to_owned())),
        "the failed write's binding is not left registered"
    );

    ui.shutdown();
}
