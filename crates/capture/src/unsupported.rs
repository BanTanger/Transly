//! A [`Platform`] for operating systems without a real capture
//! implementation. Every capability is classified [`CaptureError::Unsupported`]
//! and every read reports an empty layout, so no frame, selection or binding is
//! ever fabricated.

use transly_core::Accelerator;

use crate::audio::{AudioCaptureError, AudioDevice, AudioPlatform, AudioSource, AudioStream};
use crate::clipboard::{ClipboardPlatform, ClipboardSnapshot};
use crate::geometry::DisplayLayout;
use crate::permissions::{Capability, PermissionPlatform, PermissionStatus};
use crate::screenshot::{CapturedFrame, OverlayId, OverlayWindow, Screenshot};
use crate::selection::{ControlInfo, ControlKind};
use crate::shortcuts::{ShortcutAction, ShortcutPlatform};
use crate::{CaptureError, Platform};

/// The platform used on an OS/build without a native implementation. Every
/// native touch is refused with a classified error rather than a fake success.
pub struct UnsupportedPlatform;

impl Platform for UnsupportedPlatform {
    fn displays(&self) -> DisplayLayout {
        DisplayLayout::default()
    }

    fn overlays(&self) -> Vec<OverlayWindow> {
        Vec::new()
    }

    fn capture(&self, _region: crate::geometry::Region, _hide: &[OverlayId]) -> Result<Screenshot, CaptureError> {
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

impl ClipboardPlatform for UnsupportedPlatform {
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

impl PermissionPlatform for UnsupportedPlatform {
    fn status(&self, _capability: Capability) -> PermissionStatus {
        PermissionStatus::Unsupported
    }

    fn request(&self, _capability: Capability) -> PermissionStatus {
        PermissionStatus::Unsupported
    }
}

impl ShortcutPlatform for UnsupportedPlatform {
    fn register(&self, _action: ShortcutAction, _binding: &Accelerator) -> Result<(), CaptureError> {
        Err(CaptureError::Unsupported)
    }

    fn unregister(&self, _action: ShortcutAction, _binding: &Accelerator) {}
}

impl AudioPlatform for UnsupportedPlatform {
    fn audio_devices(&self, _source: AudioSource) -> Vec<AudioDevice> {
        Vec::new()
    }

    fn start_capture(
        &self,
        _source: AudioSource,
        _device_id: Option<&str>,
    ) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
        Err(AudioCaptureError::Unsupported)
    }
}
