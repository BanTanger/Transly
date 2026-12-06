//! macOS trackpad scroll-phase bridge.
//!
//! A WebView `wheel` event carries no gesture phase, so a two-finger swipe is
//! indistinguishable from a mouse wheel and from fingers held still after the
//! swipe. The launcher needs the release edge to decide whether a rightward
//! swipe commits. `NSEvent` reports it: AppKit sets `phase` on trackpad
//! scrolls (began/changed/ended/cancelled) and `momentumPhase` on the coast
//! after the fingers lift.
//!
//! This module installs one local monitor for the app's lifetime and forwards
//! only the phase names to the WebView. Deltas stay on the existing `wheel`
//! path, so the sign convention and the travel accumulation do not change.
//! A mouse wheel has an empty phase and no momentum, so it emits nothing and
//! the frontend keeps its settle-timer fallback.

#![cfg(target_os = "macos")]
#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventPhase};
use serde_json::json;
use tauri::{AppHandle, Emitter, Runtime};

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Install the process-wide scroll-phase monitor. Idempotent.
///
/// The returned monitor token is leaked on purpose: AppKit would stop
/// forwarding phases if it were dropped, and the monitor must live for the
/// whole app lifetime. `install` runs once from the Tauri setup hook.
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit owns the event for the duration of the block call and
        // the monitor's contract guarantees a non-null `NSEvent`.
        let event = unsafe { event.as_ref() };
        let phase = phase_name(event.phase());
        let momentum = phase_name(event.momentumPhase());
        if phase != "none" || momentum != "none" {
            let _ = handle.emit("transly:trackpad-phase", json!({ "phase": phase, "momentum": momentum }));
        }
        // Returning the event unchanged keeps normal scrolling working.
        NonNull::from(event).as_ptr()
    });
    // SAFETY: the mask names a documented AppKit event type, the block returns
    // the same event pointer it receives, and the monitor stays installed for
    // the process lifetime (the token is leaked below).
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &handler)
    };
    if let Some(monitor) = monitor {
        std::mem::forget(monitor);
    } else {
        INSTALLED.store(false, Ordering::SeqCst);
    }
}

/// The most specific phase an event carries. AppKit can report combined
/// flags; release (`ended`/`cancelled`) wins so a terminal edge is never
/// swallowed by `stationary`.
fn phase_name(phase: NSEventPhase) -> &'static str {
    if phase.contains(NSEventPhase::Cancelled) {
        "cancelled"
    } else if phase.contains(NSEventPhase::Ended) {
        "ended"
    } else if phase.contains(NSEventPhase::Began) {
        "began"
    } else if phase.contains(NSEventPhase::MayBegin) {
        "mayBegin"
    } else if phase.contains(NSEventPhase::Stationary) {
        "stationary"
    } else if phase.contains(NSEventPhase::Changed) {
        "changed"
    } else {
        "none"
    }
}

#[cfg(test)]
mod tests {
    use super::phase_name;

    #[test]
    fn release_wins_over_a_combined_phase() {
        use objc2_app_kit::NSEventPhase;
        let combined = NSEventPhase::Stationary | NSEventPhase::Ended;
        assert_eq!(phase_name(combined), "ended");
        assert_eq!(phase_name(NSEventPhase::Began), "began");
        assert_eq!(phase_name(NSEventPhase::Cancelled), "cancelled");
        assert_eq!(phase_name(NSEventPhase::None), "none");
    }
}
