//! Windows [`Platform`]: WASAPI audio capture and, for every other capability,
//! the classified `Unsupported` fallback (the visual capture surface lands with
//! its own ticket). No frame, selection, binding or audio buffer is ever
//! fabricated.

#![allow(unsafe_code)]
#![cfg(target_os = "windows")]

use transly_core::Accelerator;

use crate::audio::{AudioCaptureError, AudioDevice, AudioPlatform, AudioSource, AudioStream};
use crate::clipboard::{ClipboardPlatform, ClipboardSnapshot};
use crate::geometry::DisplayLayout;
use crate::permissions::{
    windows_permission_status, Capability, PermissionPlatform, PermissionStatus,
};
use crate::screenshot::{CapturedFrame, OverlayId, OverlayWindow, Screenshot};
use crate::selection::{ControlInfo, ControlKind};
use crate::shortcuts::{ShortcutAction, ShortcutPlatform};
use crate::{CaptureError, Platform};

/// The Windows platform. Audio capture is real WASAPI; every other native touch
/// is refused with a classified error rather than a fake success.
pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for WindowsPlatform {
    fn displays(&self) -> DisplayLayout {
        DisplayLayout::default()
    }

    fn overlays(&self) -> Vec<OverlayWindow> {
        Vec::new()
    }

    fn capture(
        &self,
        _region: crate::geometry::Region,
        _hide: &[OverlayId],
    ) -> Result<Screenshot, CaptureError> {
        Err(CaptureError::Unsupported)
    }

    fn capture_png(
        &self,
        _region: crate::geometry::Region,
        _hide: &[OverlayId],
    ) -> Result<CapturedFrame, CaptureError> {
        Err(CaptureError::Unsupported)
    }

    fn focused_control(&self) -> ControlInfo {
        ControlInfo::new(ControlKind::Unknown, None)
    }
}

impl ClipboardPlatform for WindowsPlatform {
    fn snapshot(&self) -> ClipboardSnapshot {
        ClipboardSnapshot::new(0, String::new(), false)
    }

    fn restore(&self, _snapshot: ClipboardSnapshot) -> Result<(), CaptureError> {
        Err(CaptureError::Unsupported)
    }

    fn synthesize_copy(&self) -> Result<(), CaptureError> {
        Err(CaptureError::Unsupported)
    }
}

impl PermissionPlatform for WindowsPlatform {
    fn status(&self, capability: Capability) -> PermissionStatus {
        windows_permission_status(capability)
    }

    fn request(&self, capability: Capability) -> PermissionStatus {
        windows_permission_status(capability)
    }
}

impl ShortcutPlatform for WindowsPlatform {
    fn register(&self, _action: ShortcutAction, _binding: &Accelerator) -> Result<(), CaptureError> {
        Err(CaptureError::Unsupported)
    }

    fn unregister(&self, _action: ShortcutAction, _binding: &Accelerator) {}
}

impl AudioPlatform for WindowsPlatform {
    fn audio_devices(&self, source: AudioSource) -> Vec<AudioDevice> {
        crate::windows_audio::audio_devices(source)
    }

    fn start_capture(
        &self,
        source: AudioSource,
        device_id: Option<&str>,
    ) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
        crate::windows_audio::start_capture(source, device_id)
    }
}
