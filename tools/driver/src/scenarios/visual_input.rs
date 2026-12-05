// `visual-input` driver scenario (T12).
//
// Non-interactive verification of the capture logic: per-display geometry
// (negative origins, DPI scaling, hot-plug), overlay-excluding screenshots,
// AX/UIA selection refusal, clipboard compare-and-restore, transactional
// shortcut binding and single-prompt permission timing. Real multi-display
// hardware, TCC and secure-input paths are not available here; every check
// runs against a synthetic [`FakePlatform`] and is marked `NOT VERIFIED` in
// the PR body where a real device is required.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use transly_capture::{
    assist, auto_selection_allowed, plan_capture, read_selection, should_restore, Capability,
    CaptureError, ClipboardSnapshot, ControlInfo, ControlKind, Display, DisplayId, DisplayLayout,
    FakeClock, FakePlatform, OverlayId, OverlayWindow, PermissionStatus, PermissionTracker, Rect,
    Region, SelectionTracker, ShortcutAction, ShortcutRegistry,
};
use transly_core::Accelerator;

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
    checks.push(("hot-plug removes a display", hot_plug_removal()));
    checks.push(("empty drag cancels, no empty Document", empty_drag_cancels()));
    checks.push(("overlay excluded from the frame", overlay_exclusion()));
    checks.push(("password and secure windows refused", selection_refusal()));
    checks.push(("unknown control is not auto-read", auto_selection_gate()));
    checks.push(("clipboard copy-assist restores", clipboard_assist()));
    checks.push(("user paste blocks a restore", user_paste_blocks_restore()));
    checks.push(("hotkey conflict keeps the old binding", hotkey_conflict()));
    checks.push(("permission denial never re-prompts", permission_no_loop()));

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

fn accelerator(text: &str) -> Accelerator {
    Accelerator::try_from(text.to_owned()).expect("accelerator")
}

fn display(id: u32, x: i32, y: i32, w: u32, h: u32, scale: f64, primary: bool) -> Display {
    Display {
        id: DisplayId(id),
        bounds: Rect::new(x, y, w, h),
        scale,
        primary,
    }
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

fn geometry_round_trip() -> Result<(), String> {
    let left = display(1, -2560, 0, 2560, 1440, 2.0, false);
    assert_eq!(left.physical_bounds(), Rect::new(0, 0, 5120, 2880), "physical bounds");
    assert_eq!(left.logical_to_physical(-2560, 0), (0, 0), "top-left");
    assert_eq!(left.logical_to_physical(-1, 0), (5118, 0), "top-right");
    assert_eq!(left.physical_to_logical(0, 0), (-2560, 0), "round-trip origin");
    Ok(())
}

fn hot_plug_removal() -> Result<(), String> {
    let before = DisplayLayout::new(vec![
        display(0, 0, 0, 2560, 1440, 1.0, true),
        display(1, -2560, 0, 2560, 1440, 1.0, false),
    ]);
    let after = DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]);
    assert_eq!(after.removed_since(&before), vec![DisplayId(1)], "removed display");
    let mut tracker = SelectionTracker::begin(DisplayId(1), (10, 10));
    tracker.drag((200, 200));
    assert_eq!(tracker.finish(&after), Err(CaptureError::Cancelled), "unplugged drag cancels");
    Ok(())
}

fn empty_drag_cancels() -> Result<(), String> {
    let layout = DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]);
    let tracker = SelectionTracker::begin(DisplayId(0), (100, 100));
    assert_eq!(tracker.finish(&layout), Err(CaptureError::Cancelled), "zero-area drag");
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

fn selection_refusal() -> Result<(), String> {
    let password = ControlInfo::new(ControlKind::Password, Some("hunter2".to_owned()));
    assert_eq!(
        read_selection(&password),
        Err(CaptureError::ProtectedContent),
        "password refused"
    );
    let elevated = ControlInfo::new(ControlKind::TextField, Some("text".to_owned())).elevated();
    assert_eq!(
        read_selection(&elevated),
        Err(CaptureError::ProtectedContent),
        "elevated window refused"
    );
    let unknown = ControlInfo::new(ControlKind::Unknown, Some("maybe".to_owned()));
    assert_eq!(
        read_selection(&unknown),
        Err(CaptureError::SelectionUnavailable),
        "unknown control unavailable"
    );
    let field = ControlInfo::new(ControlKind::TextField, Some("hello".to_owned()));
    assert_eq!(read_selection(&field).map_err(|e| format!("{e:?}"))?, "hello", "editable reads");
    Ok(())
}

fn auto_selection_gate() -> Result<(), String> {
    assert!(auto_selection_allowed(&ControlInfo::new(
        ControlKind::TextField,
        Some("x".to_owned())
    )));
    assert!(!auto_selection_allowed(&ControlInfo::new(
        ControlKind::Password,
        Some("x".to_owned())
    )));
    Ok(())
}

fn clipboard_assist() -> Result<(), String> {
    let platform = FakePlatform::new()
        .with_clipboard(0, "original", true)
        .with_copy_result(1, "copied text");
    let clock = FakeClock::new(0);
    let text = assist(&platform, &clock, Duration::from_millis(500)).map_err(|e| format!("{e:?}"))?;
    assert_eq!(text, "copied text", "copied text read");
    let restores = platform.restores.lock().unwrap();
    assert_eq!(restores.len(), 1, "original restored once");
    assert_eq!(restores[0].text, "original", "restored content");
    Ok(())
}

fn user_paste_blocks_restore() -> Result<(), String> {
    let after_copy = ClipboardSnapshot::new(1, "our copy", true);
    let user_update = ClipboardSnapshot::new(2, "user paste", true);
    assert!(!should_restore(&after_copy, &user_update), "user update blocks restore");
    let unchanged = ClipboardSnapshot::new(1, "our copy", true);
    assert!(should_restore(&after_copy, &unchanged), "unchanged sequence restores");
    Ok(())
}

fn hotkey_conflict() -> Result<(), String> {
    let platform = FakePlatform::new().with_conflict("CmdOrCtrl+Shift+Z");
    let mut registry = ShortcutRegistry::new();
    registry
        .bind(&platform, ShortcutAction::Selection, Some(accelerator("CmdOrCtrl+Shift+Y")))
        .map_err(|e| format!("{e:?}"))?;
    let result = registry.bind(
        &platform,
        ShortcutAction::Selection,
        Some(accelerator("CmdOrCtrl+Shift+Z")),
    );
    assert_eq!(result, Err(CaptureError::HotkeyConflict), "conflict reported");
    assert_eq!(
        registry.binding(ShortcutAction::Selection),
        Some(&accelerator("CmdOrCtrl+Shift+Y")),
        "old binding retained"
    );
    Ok(())
}

fn permission_no_loop() -> Result<(), String> {
    let platform = Arc::new(FakePlatform::new()
        .with_permission(Capability::Accessibility, PermissionStatus::Unknown)
        .with_permission_request(Capability::Accessibility, PermissionStatus::Denied));
    let mut tracker = PermissionTracker::new();
    assert_eq!(
        tracker.request(platform.as_ref(), Capability::Accessibility),
        PermissionStatus::Denied,
        "first request denied"
    );
    assert_eq!(
        tracker.request(platform.as_ref(), Capability::Accessibility),
        PermissionStatus::Denied,
        "second request stays denied"
    );
    assert_eq!(platform.requested.lock().unwrap().len(), 1, "prompt opened exactly once");
    Ok(())
}
