//! Visual-input logic against synthetic displays and a scripted platform.
//!
//! Real multi-display hardware, TCC prompts and secure-input paths are not
//! available in CI, so every rule is exercised through table-driven inputs and
//! the [`FakePlatform`] call records. Each real-device cell is left
//! `NOT VERIFIED: needs real <device/permission>` in the PR body.

use std::time::Duration;

use transly_capture::{
    Capability, CaptureError, ControlInfo, ControlKind, Display, DisplayId, DisplayLayout,
    FakeClock, FakePlatform, OverlayId, OverlayWindow, PermissionPlatform, PermissionStatus,
    PermissionTracker, Platform, Rect, Region, SelectionTracker, ShortcutAction, ShortcutRegistry,
};
use transly_core::Accelerator;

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
// Geometry: negative origins, DPI scaling, hot-plug
// ---------------------------------------------------------------------------

#[test]
fn negative_origin_display_maps_points_through_dpi() {
    // A 2560x1440 logical panel at scale 2 sits left of the primary: its frame
    // starts at x = -2560.
    let left = display(1, -2560, 0, 2560, 1440, 2.0, false);

    assert_eq!(left.physical_bounds(), Rect::new(0, 0, 5120, 2880));

    // The left monitor's top-left maps to (0, 0) in its own physical space.
    assert_eq!(left.logical_to_physical(-2560, 0), (0, 0));
    // Its top-right logical point (-1, 0) is the last physical column.
    assert_eq!(left.logical_to_physical(-1, 0), (5118, 0));
    // Round-trip back to logical space.
    assert_eq!(left.physical_to_logical(0, 0), (-2560, 0));
    // The bottom-right physical pixel is the bottom-right logical corner.
    assert_eq!(left.physical_to_logical(5120, 2880), (0, 1440));
}

#[test]
fn primary_display_sits_at_origin_and_finds_points() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let left = display(1, -2560, 0, 2560, 1440, 1.0, false);
    let layout = DisplayLayout::new(vec![primary.clone(), left.clone()]);

    assert_eq!(layout.primary().map(|d| d.id), Some(DisplayId(0)));
    assert_eq!(layout.display_at(-100, 50).map(|d| d.id), Some(DisplayId(1)));
    assert_eq!(layout.display_at(100, 50).map(|d| d.id), Some(DisplayId(0)));
    assert!(layout.display_at(-3000, 50).is_none());
}

#[test]
fn hot_plug_removal_is_detected_and_cancels_selection() {
    let before = DisplayLayout::new(vec![
        display(0, 0, 0, 2560, 1440, 1.0, true),
        display(1, -2560, 0, 2560, 1440, 1.0, false),
    ]);
    let after = DisplayLayout::new(vec![display(0, 0, 0, 2560, 1440, 1.0, true)]);

    assert_eq!(after.removed_since(&before), vec![DisplayId(1)]);

    // A drag that finished on the unplugged display cancels.
    let unplugged = display(1, -2560, 0, 2560, 1440, 1.0, false);
    let mut tracker = SelectionTracker::begin(&unplugged, (10, 10));
    tracker.drag((200, 200));
    assert_eq!(tracker.finish(&after), Err(CaptureError::Cancelled));
}

// ---------------------------------------------------------------------------
// Screenshot: drag, Esc, empty region, overlay exclusion
// ---------------------------------------------------------------------------

#[test]
fn drag_on_a_display_produces_a_valid_region() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    let mut tracker = SelectionTracker::begin(&primary, (100, 100));
    tracker.drag((400, 300));
    let region = tracker.finish(&layout).expect("region");
    assert_eq!(region.display_id, DisplayId(0));
    assert_eq!(region.rect, Rect::new(100, 100, 300, 200));
}

#[test]
fn reverse_drag_normalizes_the_rectangle() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    let mut tracker = SelectionTracker::begin(&primary, (400, 300));
    tracker.drag((100, 100));
    let region = tracker.finish(&layout).expect("region");
    assert_eq!(region.rect, Rect::new(100, 100, 300, 200));
}

#[test]
fn degenerate_drag_cancels_instead_of_an_empty_document() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    // No movement: zero-area selection.
    let tracker = SelectionTracker::begin(&primary, (100, 100));
    assert_eq!(tracker.finish(&layout), Err(CaptureError::Cancelled));

    // A one-pixel-wide sliver (zero width) is still empty.
    let mut tracker = SelectionTracker::begin(&primary, (100, 100));
    tracker.drag((100, 200));
    assert_eq!(tracker.finish(&layout), Err(CaptureError::Cancelled));
}

#[test]
fn overlay_intersecting_the_region_is_hidden_before_capture() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    let overlays = vec![
        OverlayWindow {
            id: OverlayId(1),
            bounds: Rect::new(150, 150, 100, 100),
        },
        OverlayWindow {
            id: OverlayId(2),
            bounds: Rect::new(2000, 2000, 50, 50),
        },
    ];

    let region = Region {
        display_id: DisplayId(0),
        rect: Rect::new(100, 100, 300, 200),
    };
    let plan = transly_capture::plan_capture(&layout, region, &overlays).expect("plan");
    assert_eq!(plan.hide, vec![OverlayId(1)]);
    assert_eq!(plan.region, region);
}

#[test]
fn overlay_overlap_uses_physical_pixels_at_scale_and_negative_origin() {
    let left = display(1, -2560, 0, 2560, 1440, 2.0, false);
    let layout = DisplayLayout::new(vec![left.clone()]);
    // An overlay at global logical (-2460, 100) -> physical (( -2460 - -2560 )*2, 100*2) = (200, 200).
    let overlays = vec![OverlayWindow {
        id: OverlayId(9),
        bounds: Rect::new(-2460, 100, 50, 50),
    }];
    let region = Region {
        display_id: DisplayId(1),
        rect: Rect::new(180, 180, 100, 100),
    };
    let plan = transly_capture::plan_capture(&layout, region, &overlays).expect("plan");
    assert_eq!(plan.hide, vec![OverlayId(9)]);
}

// ---------------------------------------------------------------------------
// Selection: password, secure window, empty and unknown controls
// ---------------------------------------------------------------------------

#[test]
fn password_and_secure_windows_are_never_read() {
    let password = ControlInfo::new(ControlKind::Password, Some("hunter2".to_owned()));
    assert_eq!(
        transly_capture::read_selection(&password),
        Err(CaptureError::ProtectedContent)
    );

    let secure = ControlInfo::new(ControlKind::SecureWindow, Some("secret".to_owned()));
    assert_eq!(
        transly_capture::read_selection(&secure),
        Err(CaptureError::ProtectedContent)
    );

    let elevated = ControlInfo::new(ControlKind::TextField, Some("text".to_owned())).elevated();
    assert_eq!(
        transly_capture::read_selection(&elevated),
        Err(CaptureError::ProtectedContent)
    );
}

#[test]
fn empty_unknown_and_unsupported_selections_are_unavailable() {
    let empty = ControlInfo::new(ControlKind::TextField, None);
    assert_eq!(
        transly_capture::read_selection(&empty),
        Err(CaptureError::SelectionUnavailable)
    );

    let blank = ControlInfo::new(ControlKind::TextField, Some("   ".to_owned()));
    assert_eq!(
        transly_capture::read_selection(&blank),
        Err(CaptureError::SelectionUnavailable)
    );

    let unknown = ControlInfo::new(ControlKind::Unknown, Some("maybe secret".to_owned()));
    assert_eq!(
        transly_capture::read_selection(&unknown),
        Err(CaptureError::SelectionUnavailable)
    );
}

#[test]
fn editable_control_reads_non_empty_selection() {
    let field = ControlInfo::new(ControlKind::TextField, Some("  hello  ".to_owned()));
    assert_eq!(transly_capture::read_selection(&field).expect("text"), "  hello  ");
}

#[test]
fn auto_selection_only_accepts_safe_editable_controls() {
    assert!(transly_capture::auto_selection_allowed(&ControlInfo::new(
        ControlKind::TextField,
        Some("x".to_owned())
    )));
    assert!(!transly_capture::auto_selection_allowed(&ControlInfo::new(
        ControlKind::Password,
        Some("x".to_owned())
    )));
    assert!(!transly_capture::auto_selection_allowed(&ControlInfo::new(
        ControlKind::Unknown,
        None
    )));
}

// ---------------------------------------------------------------------------
// Clipboard: copy assist and compare-and-restore
// ---------------------------------------------------------------------------

#[test]
fn copy_assist_reads_new_text_and_restores_the_original() {
    let platform = FakePlatform::new()
        .with_clipboard(0, "original text", true)
        .with_copy_result(1, "copied text");
    let clock = FakeClock::new(0);

    let text = transly_capture::assist(&platform, &clock, Duration::from_millis(500)).expect("read");
    assert_eq!(text, "copied text");
    assert_eq!(*platform.copies.lock().unwrap(), 1);

    // Nothing else changed: the original was restored.
    let restores = platform.restores.lock().unwrap();
    assert_eq!(restores.len(), 1);
    assert_eq!(restores[0].text, "original text");
    assert_eq!(restores[0].sequence, 0);
}

#[test]
fn copy_assist_with_no_selection_yields_unavailable() {
    let platform = FakePlatform::new().with_clipboard(0, "", true);
    let clock = FakeClock::new(0);
    assert_eq!(
        transly_capture::assist(&platform, &clock, Duration::from_millis(500)),
        Err(CaptureError::SelectionUnavailable)
    );
    assert_eq!(*platform.copies.lock().unwrap(), 1);
    assert!(platform.restores.lock().unwrap().is_empty());
}

#[test]
fn copy_assist_with_empty_copy_result_yields_unavailable() {
    let platform = FakePlatform::new()
        .with_clipboard(0, "", true)
        .with_copy_result(1, "  ");
    let clock = FakeClock::new(0);
    assert_eq!(
        transly_capture::assist(&platform, &clock, Duration::from_millis(500)),
        Err(CaptureError::SelectionUnavailable)
    );
    assert!(platform.restores.lock().unwrap().is_empty());
}

#[test]
fn unrecoverable_clipboard_never_injects_a_copy() {
    let platform = FakePlatform::new().with_clipboard(0, "original", false);
    let clock = FakeClock::new(0);
    assert_eq!(
        transly_capture::assist(&platform, &clock, Duration::from_millis(500)),
        Err(CaptureError::SelectionUnavailable)
    );
    assert_eq!(*platform.copies.lock().unwrap(), 0);
}

// ---------------------------------------------------------------------------
// Permissions: single prompt, denial is sticky
// ---------------------------------------------------------------------------

#[test]
fn permission_request_fires_exactly_once_for_a_grant() {
    let platform = FakePlatform::new()
        .with_permission(Capability::ScreenCapture, PermissionStatus::Unknown)
        .with_permission_request(Capability::ScreenCapture, PermissionStatus::Granted);
    let mut tracker = PermissionTracker::new();

    assert_eq!(
        tracker.request(&platform, Capability::ScreenCapture),
        PermissionStatus::Granted
    );
    assert_eq!(
        tracker.request(&platform, Capability::ScreenCapture),
        PermissionStatus::Granted
    );
    // The OS prompt was opened once, not on the second call.
    assert_eq!(platform.requested.lock().unwrap().len(), 1);
}

#[test]
fn a_denial_is_never_re_prompted() {
    let platform = FakePlatform::new()
        .with_permission(Capability::Accessibility, PermissionStatus::Unknown)
        .with_permission_request(Capability::Accessibility, PermissionStatus::Denied);
    let mut tracker = PermissionTracker::new();

    assert_eq!(
        tracker.request(&platform, Capability::Accessibility),
        PermissionStatus::Denied
    );
    assert_eq!(
        tracker.request(&platform, Capability::Accessibility),
        PermissionStatus::Denied
    );
    // No popup loop: the platform was asked exactly once.
    assert_eq!(platform.requested.lock().unwrap().len(), 1);
}

#[test]
fn terminal_statuses_skip_the_prompt_entirely() {
    let platform = FakePlatform::new()
        .with_permission(Capability::InputMonitoring, PermissionStatus::Restricted);
    let mut tracker = PermissionTracker::new();

    assert_eq!(
        tracker.request(&platform, Capability::InputMonitoring),
        PermissionStatus::Restricted
    );
    assert!(platform.requested.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Shortcuts: transactional bind keeps the old binding on conflict
// ---------------------------------------------------------------------------

#[test]
fn successful_bind_releases_the_old_and_records_the_new() {
    let platform = FakePlatform::new();
    let mut registry = ShortcutRegistry::new();

    registry
        .bind(&platform, ShortcutAction::Selection, Some(accelerator("CmdOrCtrl+Shift+Y")))
        .expect("first bind");
    registry
        .bind(&platform, ShortcutAction::Selection, Some(accelerator("CmdOrCtrl+Shift+U")))
        .expect("rebind");

    assert_eq!(
        registry.binding(ShortcutAction::Selection),
        Some(&accelerator("CmdOrCtrl+Shift+U"))
    );
    let unregistered = platform.unregistered.lock().unwrap();
    assert_eq!(unregistered.len(), 1);
    assert_eq!(unregistered[0].1, "CmdOrCtrl+Shift+Y");
}

#[test]
fn rebind_leaves_the_new_binding_live_on_the_os() {
    // The platform records registrations by binding value, so it can tell the
    // exact binding being released. After a rebind the old binding must be
    // gone and the new one live, and the registry must report the new one.
    let platform = FakePlatform::new();
    let mut registry = ShortcutRegistry::new();
    let old = accelerator("CmdOrCtrl+Shift+Y");
    let new = accelerator("CmdOrCtrl+Shift+U");

    registry
        .bind(&platform, ShortcutAction::Selection, Some(old.clone()))
        .expect("first bind");
    registry
        .bind(&platform, ShortcutAction::Selection, Some(new.clone()))
        .expect("rebind");

    assert_eq!(registry.binding(ShortcutAction::Selection), Some(&new));
    assert_eq!(
        registry.snapshot().get(&ShortcutAction::Selection).cloned().flatten(),
        Some(new.clone())
    );

    let live = platform.live.lock().unwrap();
    assert!(
        live.contains(&(ShortcutAction::Selection, new.as_str().to_owned())),
        "the new binding must be live"
    );
    assert!(
        !live.contains(&(ShortcutAction::Selection, old.as_str().to_owned())),
        "the old binding must be released"
    );
}

#[test]
fn reserved_shortcuts_are_never_registered() {
    let platform = FakePlatform::new();
    let mut registry = ShortcutRegistry::new();

    for reserved in [
        "CmdOrCtrl+Q",
        "Cmd+Q",
        "Command+Q",
        "CmdOrCtrl+Alt+Esc",
        "Alt+F4",
        "CmdOrCtrl+Tab",
    ] {
        let result =
            registry.bind(&platform, ShortcutAction::Launcher, Some(accelerator(reserved)));
        assert_eq!(result, Err(CaptureError::HotkeyConflict), "{reserved}");
    }

    assert_eq!(registry.binding(ShortcutAction::Launcher), None);
    assert!(platform.registered.lock().unwrap().is_empty());
    assert!(platform.live.lock().unwrap().is_empty());
}

#[test]
fn conflicting_bind_keeps_the_old_binding_and_releases_nothing() {
    let platform = FakePlatform::new().with_conflict("CmdOrCtrl+Shift+Z");
    let mut registry = ShortcutRegistry::new();
    registry
        .bind(&platform, ShortcutAction::Selection, Some(accelerator("CmdOrCtrl+Shift+Y")))
        .expect("initial bind");

    let result = registry.bind(
        &platform,
        ShortcutAction::Selection,
        Some(accelerator("CmdOrCtrl+Shift+Z")),
    );
    assert_eq!(result, Err(CaptureError::HotkeyConflict));

    // The old binding is untouched; nothing was unregistered.
    assert_eq!(
        registry.binding(ShortcutAction::Selection),
        Some(&accelerator("CmdOrCtrl+Shift+Y"))
    );
    assert!(platform.unregistered.lock().unwrap().is_empty());
}

#[test]
fn disabling_an_action_releases_its_binding() {
    let platform = FakePlatform::new();
    let mut registry = ShortcutRegistry::new();
    registry
        .bind(&platform, ShortcutAction::Selection, Some(accelerator("CmdOrCtrl+Shift+Y")))
        .expect("bind");

    registry
        .bind(&platform, ShortcutAction::Selection, None)
        .expect("disable");

    assert_eq!(registry.binding(ShortcutAction::Selection), None);
    assert_eq!(platform.unregistered.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// Shortcuts: same-app accelerator overlap
// ---------------------------------------------------------------------------

#[test]
fn same_app_overlap_is_a_hotkey_conflict() {
    let platform = FakePlatform::new();
    let mut registry = ShortcutRegistry::new();
    registry
        .bind(
            &platform,
            ShortcutAction::Selection,
            Some(accelerator("CmdOrCtrl+Shift+Y")),
        )
        .expect("selection bind");

    // The same accelerator claimed by a different action is a conflict even
    // though the platform would accept the registration (design §4).
    let result = registry.bind(
        &platform,
        ShortcutAction::Screenshot,
        Some(accelerator("CmdOrCtrl+Shift+Y")),
    );
    assert_eq!(result, Err(CaptureError::HotkeyConflict));
    // Nothing changed: no second registration, and the first binding stays.
    assert_eq!(
        registry.binding(ShortcutAction::Screenshot),
        None,
        "screenshot must stay unbound"
    );
    assert_eq!(
        registry.binding(ShortcutAction::Selection),
        Some(&accelerator("CmdOrCtrl+Shift+Y"))
    );
    assert_eq!(platform.registered.lock().unwrap().len(), 1);
    assert!(platform.unregistered.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Permissions: Unknown -> Denied stays denied through a refresh
// ---------------------------------------------------------------------------

#[test]
fn unknown_to_denied_stays_denied_through_refresh() {
    // The platform keeps reporting `Unknown` (it only knows the answer after a
    // prompt); the tracker asked once and recorded a denial. A later `refresh`
    // must not erase that denial.
    let platform = FakePlatform::new()
        .with_permission(Capability::Accessibility, PermissionStatus::Unknown)
        .with_permission_request(Capability::Accessibility, PermissionStatus::Denied);
    let mut tracker = PermissionTracker::new();

    assert_eq!(
        tracker.request(&platform, Capability::Accessibility),
        PermissionStatus::Denied
    );
    // A refresh re-reads the platform (still Unknown), but the denial sticks.
    tracker.refresh(&platform);
    assert_eq!(
        tracker.status(Capability::Accessibility),
        PermissionStatus::Denied
    );
    // And a second request still reports the remembered denial, no re-prompt.
    assert_eq!(
        tracker.request(&platform, Capability::Accessibility),
        PermissionStatus::Denied
    );
    assert_eq!(platform.requested.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// Overlay exclusion at fractional DPI
// ---------------------------------------------------------------------------

#[test]
fn fractional_dpi_overlay_sliver_is_hidden() {
    // 1600x900 logical at scale 1.25 -> 2000x1125 physical.
    let panel = display(0, 0, 0, 1600, 900, 1.25, true);
    let layout = DisplayLayout::new(vec![panel.clone()]);
    // An overlay at global logical (10, 10) with size (100, 100) spans physical
    // [12.5, 137.5]; the region starts at physical x=12, so the sub-pixel edge
    // columns 12..13 must still count as intersecting.
    let overlays = vec![OverlayWindow {
        id: OverlayId(1),
        bounds: Rect::new(10, 10, 100, 100),
    }];
    let region = Region {
        display_id: DisplayId(0),
        rect: Rect::new(12, 12, 120, 120),
    };
    let plan = transly_capture::plan_capture(&layout, region, &overlays).expect("plan");
    assert_eq!(plan.hide, vec![OverlayId(1)]);
}

// ---------------------------------------------------------------------------
// Drag clamped to the starting display
// ---------------------------------------------------------------------------

#[test]
fn drag_crossing_the_display_edge_is_clamped() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let layout = DisplayLayout::new(vec![primary.clone()]);
    let mut tracker = SelectionTracker::begin(&primary, (2400, 1300));
    // A cursor far off the panel (on another display) clamps to the edge, so
    // the finished region stays inside the starting display and is valid.
    tracker.drag((9000, 9000));
    let region = tracker.finish(&layout).expect("clamped region");
    assert_eq!(region.rect, Rect::new(2400, 1300, 160, 140));
    assert!(region.is_valid(&primary));
}

// ---------------------------------------------------------------------------
// Esc cancels an in-progress drag
// ---------------------------------------------------------------------------

#[test]
fn esc_cancels_an_in_progress_drag() {
    let primary = display(0, 0, 0, 2560, 1440, 1.0, true);
    let mut tracker = SelectionTracker::begin(&primary, (100, 100));
    tracker.drag((400, 300));
    assert_eq!(tracker.cancel(), Err(CaptureError::Cancelled));
}

// ---------------------------------------------------------------------------
// Unsupported platform: classify, never fabricate
// ---------------------------------------------------------------------------

#[test]
fn unsupported_platform_classifies_instead_of_fabricating() {
    let platform = transly_capture::unsupported::UnsupportedPlatform;

    // No fabricated layout or frame: an empty layout and a classified error.
    assert!(platform.displays().is_empty());
    let region = Region {
        display_id: DisplayId(0),
        rect: Rect::new(0, 0, 100, 100),
    };
    assert_eq!(
        platform.capture(region, &[]),
        Err(CaptureError::Unsupported),
        "capture is classified, not fabricated"
    );

    // No fabricated selection or bind success.
    assert_eq!(platform.focused_control().kind, ControlKind::Unknown);
    assert_eq!(
        platform.status(Capability::ScreenCapture),
        PermissionStatus::Unsupported
    );
    let mut registry = ShortcutRegistry::new();
    assert_eq!(
        registry.bind(
            &platform,
            ShortcutAction::Selection,
            Some(accelerator("CmdOrCtrl+Shift+Y")),
        ),
        Err(CaptureError::Unsupported),
        "bind is classified, not a fake success"
    );
}
