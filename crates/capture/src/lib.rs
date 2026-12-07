#![deny(unsafe_code)]
//! Native capture for the desktop shell: display geometry, region screenshot,
//! AX/UIA selection, clipboard compare-and-restore, permission timing and
//! shortcut registration.
//!
//! This crate is `#![deny(unsafe_code)]`: the OS FFI lives behind [`Platform`],
//! implemented by the app host. Test and driver doubles live in the
//! `fixture` module, which is compiled only under
//! `cfg(any(test, feature = "fixture"))`; everything else is
//! platform-independent logic with deterministic behaviour.

pub mod audio;
pub mod clipboard;
pub mod clock;
#[cfg(any(test, feature = "fixture"))]
pub mod fixture;
pub mod geometry;
pub mod permissions;
pub mod screenshot;
pub mod selection;
pub mod shortcuts;
pub mod unsupported;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_audio;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_audio;

use std::sync::Arc;
use std::time::Duration;

pub use audio::{
    AudioCaptureError, AudioDevice, AudioPlatform, AudioSource, AudioStream, PcmFrame,
    PCM_FRAME_BYTES, PCM_FRAME_MILLIS, PCM_SAMPLE_RATE,
};
pub use clipboard::{
    assist, should_restore, ClipboardPlatform, ClipboardSnapshot,
};
#[cfg(any(test, feature = "fixture"))]
pub use fixture::{FakeClock, FakePlatform};
pub use clock::SystemClock;
pub use geometry::{Display, DisplayId, DisplayLayout, Rect, Region};
pub use permissions::{
    Capability, PermissionPlatform, PermissionStatus, PermissionTracker,
};
pub use screenshot::{
    overlays_in_region, plan_capture, CapturePlan, CapturedFrame, OverlayId, OverlayWindow,
    Screenshot, SelectionTracker,
};
pub use selection::{
    auto_selection_allowed, read_selection, ControlInfo, ControlKind,
};
pub use shortcuts::{ShortcutAction, ShortcutPlatform, ShortcutRegistry};

/// A capture failure, classified for the IPC boundary.
///
/// The command layer maps each variant to a frozen [`transly_core::ErrorCode`]
/// and a stable message key; see `src-tauri/src/commands/capture.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// The user denied (or the OS blocked) a required capability.
    PermissionDenied,
    /// A shortcut registration conflicted; the old binding is unchanged.
    HotkeyConflict,
    /// `Esc`, a display unplugged mid-drag, or a degenerate selection.
    Cancelled,
    /// No readable selection; fall back to manual copy or explicit OCR.
    SelectionUnavailable,
    /// The user updated the clipboard after our copy; do not restore.
    ClipboardChanged,
    /// A password field, secure desktop or higher-privilege window.
    ProtectedContent,
    /// The platform does not provide the requested capability.
    Unsupported,
    /// An unexpected platform failure.
    Internal,
}

/// A monotonic clock, used to bound the clipboard copy-assist wait.
pub trait Clock: Send + Sync {
    fn now_millis(&self) -> u64;
    fn sleep(&self, duration: Duration);
}

/// The operating-system seam for native capture.
///
/// One implementation backs the shipped app; [`fixture::FakePlatform`] backs
/// tests and the non-interactive driver scenario with synthetic displays and
/// scripted answers.
pub trait Platform: ClipboardPlatform + PermissionPlatform + ShortcutPlatform + AudioPlatform {
    /// The physical displays in their global logical layout.
    fn displays(&self) -> DisplayLayout;

    /// App-owned overlay windows currently on screen (global logical coords).
    fn overlays(&self) -> Vec<OverlayWindow>;

    /// Capture a physical-pixel region on one display, hiding `hide` first.
    fn capture(&self, region: Region, hide: &[OverlayId]) -> Result<Screenshot, CaptureError>;

    /// Capture the same region as a PNG for the OCR stage. Separate from
    /// [`Self::capture`] so the metadata-only callers never receive pixels and
    /// an OS without an encoder reports `Unsupported`.
    fn capture_png(
        &self,
        region: Region,
        hide: &[OverlayId],
    ) -> Result<CapturedFrame, CaptureError>;

    /// The focused control and its current selection.
    fn focused_control(&self) -> ControlInfo;
}

/// The production platform for the host OS.
///
/// On macOS this is the real CoreGraphics/AX/NSPasteboard/Carbon
/// implementation. On an OS/build without one, it is
/// [`unsupported::UnsupportedPlatform`], which classifies every capability as
/// [`CaptureError::Unsupported`] instead of fabricating frames, selections or
/// bind successes.
pub fn product_platform() -> Arc<dyn Platform> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosPlatform::new())
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows::WindowsPlatform::new())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Arc::new(unsupported::UnsupportedPlatform)
    }
}
