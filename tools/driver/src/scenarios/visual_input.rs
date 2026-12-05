// `visual-input` driver scenario (T12).
//
// Non-interactive verification of the capture surface, driven through the
// shipped command layer (`ui_invoke`/registry): per-display geometry, screenshots,
// selection refusal, clipboard compare-and-restore, transactional shortcut
// binding and single-prompt permission timing. Direct checks remain only for
// internal invariants the WebView surface does not expose (geometry conversion,
// overlay exclusion, clipboard assist). Real multi-display hardware, TCC and
// secure-input paths are not available here; every check runs against a
// synthetic [`FakePlatform`] injected through [`JobHostConfig::with_capture`].

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_capture::{
    assist, plan_capture, should_restore, Capability, ClipboardSnapshot, Display, DisplayId,
    DisplayLayout, FakeClock, FakePlatform, OverlayId, OverlayWindow, Rect, Region,
};
use transly_core::{ApiError, ErrorCode};
use transly_runtime::engine::EngineLaunch;

use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "visual-input",
        description: "visual input: geometry, screenshot, selection, clipboard, hotkeys, permissions",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let evidence = parse_evidence(arguments)?;

    let mut checks: Vec<(&'static str, Result<(), String>)> = Vec::new();
    checks.push(("negative-origin DPI round-trip", geometry_round_trip()));
    checks.push(("overlay excluded from the frame", overlay_exclusion()));
    checks.push(("clipboard copy-assist restores; user paste blocks", clipboard_assist()));
    checks.push(("get_state reports displays permissions shortcuts", get_state_reports()));
    checks.push(("screen_region capture succeeds after permission", screen_region_captures()));
    checks.push(("removed display cancels the capture", removed_display_cancels()));
    checks.push(("degenerate region cancels, no empty Document", degenerate_region_cancels()));
    checks.push(("selection returns editable text; auto needs opt-in", selection_reads_and_auto_gate()));
    checks.push(("password control is refused", password_refused()));
    checks.push(("hotkey overlap and conflict keep the old binding", hotkey_conflict()));
    checks.push(("denied permission never re-prompts; unsupported refused", permission_rules()));
    checks.push(("stop capture acknowledges the cancel", stop_capture_ack()));

    let mut transcript = String::new();
    let mut passed = 0;
    let mut failed = 0;
    for (name, result) in &checks {
        match result {
            Ok(()) => {
                passed += 1;
                transcript.push_str(&format!("PASS  {name}\n"));
            }
            Err(error) => {
                failed += 1;
                transcript.push_str(&format!("FAIL  {name}: {error}\n"));
            }
        }
    }
    transcript.push_str(&format!(
        "\nvisual-input: {passed} passed, {failed} failed (of {} checks)\n",
        checks.len()
    ));

    print!("{transcript}");
    write_evidence(&evidence, &transcript)?;

    if failed > 0 {
        return Err(format!("{failed} visual-input checks failed"));
    }
    Ok(())
}

fn parse_evidence(arguments: &[String]) -> Result<PathBuf, String> {
    let mut evidence = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--evidence" => {
                let value = arguments.get(index + 1).cloned().ok_or_else(|| {
                    "--evidence requires a value".to_owned()
                })?;
                if evidence.replace(PathBuf::from(value)).is_some() {
                    return Err("--evidence was given twice".to_owned());
                }
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(evidence.unwrap_or_else(|| PathBuf::from("verification/visual-input/host")))
}

fn write_evidence(directory: &PathBuf, transcript: &str) -> Result<(), String> {
    fs::create_dir_all(directory)
        .map_err(|error| format!("create evidence dir {}: {error}", directory.display()))?;
    let path = directory.join("transcript.txt");
    fs::write(&path, transcript)
        .map_err(|error| format!("write evidence {}: {error}", path.display()))?;
    Ok(())
}

fn display(id: u32, x: i32, y: i32, w: u32, h: u32, scale: f64, primary: bool) -> Display {
    Display {
        id: DisplayId(id),
        bounds: Rect::new(x, y, w, h),
        scale,
        primary,
    }
}

/// Build the shipped command layer (`UiHost` + registry) over a scripted
/// platform, run `f`, and shut the host down.
fn with_host<R>(
    platform: FakePlatform,
    f: impl FnOnce(&UiHost, &Arc<FakePlatform>) -> R,
) -> R {
    let platform = Arc::new(platform);
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_capture(platform.clone());
    let host = JobHost::open_hermetic(config).expect("hermetic job host");
    let ui = UiHost::new(Some(host));
    let result = f(&ui, &platform);
    ui.shutdown();
    result
}

/// Invoke a command through the checked `ui_invoke` surface and unwrap the data.
fn call(ui: &UiHost, command: &str, args: Value) -> Result<Value, String> {
    invoke_checked(ui, command, Some(args)).map_err(|error| format!("{command}: {error:?}"))
}

/// Invoke a command and require the given classified failure.
fn call_err(ui: &UiHost, command: &str, args: Value) -> Result<ApiError, String> {
    match invoke_checked(ui, command, Some(args)) {
        Ok(data) => Err(format!("{command} unexpectedly succeeded: {data}")),
        Err(error) => Ok(error),
    }
}

// ---------------------------------------------------------------------------
// Direct internal invariants (no WebView surface exposes these)
// ---------------------------------------------------------------------------

fn geometry_round_trip() -> Result<(), String> {
    let left = display(1, -2560, 0, 2560, 1440, 2.0, false);
    assert_eq!(left.physical_bounds(), Rect::new(0, 0, 5120, 2880), "physical bounds");
    assert_eq!(left.logical_to_physical(-2560, 0), (0, 0), "top-left");
    assert_eq!(left.logical_to_physical(-1, 0), (5118, 0), "top-right");
    assert_eq!(left.physical_to_logical(0, 0), (-2560, 0), "round-trip origin");
    Ok(())
}

fn overlay_exclusion() -> Result<(), String> {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    let overlays = vec![OverlayWindow {
        id: OverlayId(1),
        bounds: Rect::new(150, 150, 100, 100),
    }];
    let region = Region {
        display_id: DisplayId(0),
        rect: Rect::new(100, 100, 300, 200),
    };
    let plan = plan_capture(&layout, region, &overlays).map_err(|error| format!("{error:?}"))?;
    assert_eq!(plan.hide, vec![OverlayId(1)], "intersecting overlay hidden");
    Ok(())
}

fn clipboard_assist() -> Result<(), String> {
    let platform = FakePlatform::new()
        .with_clipboard(0, "original", true)
        .with_copy_result(1, "copied text");
    let clock = FakeClock::new(0);
    let text = assist(&platform, &clock, Duration::from_millis(500)).map_err(|e| format!("{e:?}"))?;
    assert_eq!(text, "copied text", "copied text read");
    assert_eq!(platform.restores.lock().unwrap().len(), 1, "original restored once");
    // The compare-and-restore invariant: a newer user paste blocks a restore.
    let after_copy = ClipboardSnapshot::new(1, "our copy", true);
    let user_update = ClipboardSnapshot::new(2, "user paste", true);
    assert!(!should_restore(&after_copy, &user_update), "user update blocks restore");
    Ok(())
}

// ---------------------------------------------------------------------------
// Shipped surface, driven through `ui_invoke`/registry
// ---------------------------------------------------------------------------

fn get_state_reports() -> Result<(), String> {
    with_host(
        FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]))
            .with_permission(Capability::ScreenCapture, transly_capture::PermissionStatus::Granted),
        |ui, _platform| {
            let out = call(ui, "desktop_get_state", json!({}))?;
            assert_eq!(out["displays"].as_array().map(|a| a.len()), Some(1), "one display");
            assert_eq!(out["permissions"]["screen_capture"], "granted", "screen granted");
            assert_eq!(out["permissions"]["accessibility"], "unknown", "unknown until asked");
            Ok(())
        },
    )
}

fn screen_region_captures() -> Result<(), String> {
    with_host(
        FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]))
            .with_permission(Capability::ScreenCapture, transly_capture::PermissionStatus::Unknown)
            .with_permission_request(Capability::ScreenCapture, transly_capture::PermissionStatus::Granted),
        |ui, platform| {
            let out = call(
                ui,
                "desktop_start_capture",
                json!({
                    "kind": "screen_region",
                    "options": { "display_id": 0, "rect": { "x": 10, "y": 20, "width": 100, "height": 50 } }
                }),
            )?;
            assert_eq!(out["width"], 100, "width");
            assert_eq!(out["height"], 50, "height");
            assert_eq!(out["display_id"], 0, "display id");
            assert_eq!(platform.requested.lock().unwrap().len(), 1, "one prompt");
            Ok(())
        },
    )
}

fn removed_display_cancels() -> Result<(), String> {
    with_host(
        FakePlatform::new()
            .with_permission(Capability::ScreenCapture, transly_capture::PermissionStatus::Granted),
        |ui, _platform| {
            let error = call_err(
                ui,
                "desktop_start_capture",
                json!({
                    "kind": "screen_region",
                    "options": { "display_id": 9, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }
                }),
            )?;
            assert_eq!(error.code, ErrorCode::Cancelled, "removed display cancels");
            Ok(())
        },
    )
}

fn degenerate_region_cancels() -> Result<(), String> {
    with_host(
        FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]))
            .with_permission(Capability::ScreenCapture, transly_capture::PermissionStatus::Granted),
        |ui, _platform| {
            let error = call_err(
                ui,
                "desktop_start_capture",
                json!({
                    "kind": "screen_region",
                    "options": { "display_id": 0, "rect": { "x": 0, "y": 0, "width": 0, "height": 50 } }
                }),
            )?;
            assert_eq!(error.code, ErrorCode::Cancelled, "zero-area region cancels");
            Ok(())
        },
    )
}

fn selection_reads_and_auto_gate() -> Result<(), String> {
    use transly_capture::{ControlInfo, ControlKind};
    with_host(
        FakePlatform::new().with_control(ControlInfo::new(ControlKind::TextField, Some("hello".to_owned()))),
        |ui, _platform| {
            let out = call(
                ui,
                "desktop_start_capture",
                json!({ "kind": "selection", "options": { "auto": false } }),
            )?;
            assert_eq!(out["text"], "hello", "editable text read");

            // `auto` needs the persisted opt-in, which the fresh store does not
            // record, so the automatic path is refused.
            let error = call_err(
                ui,
                "desktop_start_capture",
                json!({ "kind": "selection", "options": { "auto": true } }),
            )?;
            assert_eq!(error.code, ErrorCode::InputRequired, "auto without opt-in refused");
            Ok(())
        },
    )
}

fn password_refused() -> Result<(), String> {
    use transly_capture::{ControlInfo, ControlKind};
    with_host(
        FakePlatform::new().with_control(ControlInfo::new(ControlKind::Password, Some("hunter2".to_owned()))),
        |ui, _platform| {
            let error = call_err(
                ui,
                "desktop_start_capture",
                json!({ "kind": "selection", "options": { "auto": false } }),
            )?;
            assert_eq!(error.code, ErrorCode::SourceUnavailable, "password refused");
            assert_eq!(error.message_key.as_str(), "capture.protected_content");
            Ok(())
        },
    )
}

fn hotkey_conflict() -> Result<(), String> {
    with_host(FakePlatform::new(), |ui, _platform| {
        call(
            ui,
            "desktop_bind_shortcut",
            json!({ "action": "selection", "accelerator": "CmdOrCtrl+Shift+Y" }),
        )?;

        // Same-app overlap: a second action claiming the same accelerator is a
        // conflict even though the platform would accept the registration.
        let error = call_err(
            ui,
            "desktop_bind_shortcut",
            json!({ "action": "screenshot", "accelerator": "CmdOrCtrl+Shift+Y" }),
        )?;
        assert_eq!(error.code, ErrorCode::InvalidArgument, "same-app overlap");
        assert_eq!(error.message_key.as_str(), "capture.hotkey_conflict");

        let out = call(ui, "desktop_get_state", json!({}))?;
        assert_eq!(out["shortcuts"]["selection"], "CmdOrCtrl+Shift+Y", "old binding kept");
        assert!(out["shortcuts"]["screenshot"].is_null(), "screenshot stays unbound");
        Ok(())
    })
}

fn permission_rules() -> Result<(), String> {
    with_host(
        FakePlatform::new()
            .with_permission(Capability::Accessibility, transly_capture::PermissionStatus::Unknown)
            .with_permission_request(Capability::Accessibility, transly_capture::PermissionStatus::Denied),
        |ui, platform| {
            let first = call(
                ui,
                "desktop_request_permission",
                json!({ "capability": "accessibility" }),
            )?;
            assert_eq!(first["status"], "denied", "first request denied");
            let second = call(
                ui,
                "desktop_request_permission",
                json!({ "capability": "accessibility" }),
            )?;
            assert_eq!(second["status"], "denied", "second request stays denied");
            assert_eq!(platform.requested.lock().unwrap().len(), 1, "prompt opened exactly once");

            // The capture surface only requests the first three capabilities.
            for capability in ["system_audio", "microphone"] {
                let error = call_err(
                    ui,
                    "desktop_request_permission",
                    json!({ "capability": capability }),
                )?;
                assert_eq!(error.code, ErrorCode::PermissionDenied, "{capability} refused");
                assert_eq!(error.message_key.as_str(), "capture.unsupported");
            }
            Ok(())
        },
    )
}

fn stop_capture_ack() -> Result<(), String> {
    with_host(FakePlatform::new(), |ui, _platform| {
        let out = call(ui, "desktop_stop_capture", json!({ "capture_id": "c1" }))?;
        assert_eq!(out["capture_id"], "c1", "capture id echoed");
        assert_eq!(out["cancelled"], true, "cancel acknowledged");
        Ok(())
    })
}
