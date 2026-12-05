//! A scriptable [`Platform`] and [`Clock`] double for tests and the
//! non-interactive driver scenario.
//!
//! Every OS touch is recorded so a test can assert *observable behaviour*: how
//! many times a permission prompt was opened, whether the clipboard was
//! restored, whether a conflicting shortcut kept its old binding. The shipped
//! app swaps this for the real FFI-backed platform.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use transly_core::Accelerator;

use crate::audio::{
    AudioCaptureError, AudioDevice, AudioPlatform, AudioSource, AudioStream, PcmFrame,
};
use crate::clipboard::ClipboardPlatform;
use crate::geometry::{DisplayLayout, Region};
use crate::permissions::{Capability, PermissionPlatform, PermissionStatus};
use crate::screenshot::{CapturedFrame, OverlayId, OverlayWindow, Screenshot};
use crate::selection::{ControlInfo, ControlKind};
use crate::shortcuts::{ShortcutAction, ShortcutPlatform};
use crate::{CaptureError, Clock, Platform};

/// A valid 1x1 PNG. The fixture stands in for a real frame so the OCR handoff
/// can be exercised without a display; the recorded region is authoritative.
const FIXTURE_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
    0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 252, 207, 192, 80, 15,
    0, 4, 133, 1, 128, 132, 169, 140, 33, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// A real monotonic clock (millisecond resolution).
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// A clock that advances only when `sleep` is called, for deterministic waits.
#[derive(Default)]
pub struct FakeClock {
    millis: Mutex<u64>,
}

impl FakeClock {
    pub fn new(millis: u64) -> Self {
        Self {
            millis: Mutex::new(millis),
        }
    }

    pub fn advance(&self, duration: Duration) {
        *self.millis.lock().unwrap() += duration.as_millis() as u64;
    }

    pub fn now(&self) -> u64 {
        *self.millis.lock().unwrap()
    }
}

impl Clock for FakeClock {
    fn now_millis(&self) -> u64 {
        self.now()
    }

    fn sleep(&self, duration: Duration) {
        self.advance(duration);
    }
}

/// The scripted platform. `synthesize_copy` sets `clipboard` to the snapshot in
/// `on_copy`, if one is configured, so the wait loop observes a real change.
pub struct FakePlatform {
    displays: Mutex<DisplayLayout>,
    overlays: Mutex<Vec<OverlayWindow>>,
    control: Mutex<ControlInfo>,
    clipboard: Mutex<crate::ClipboardSnapshot>,
    on_copy: Mutex<Option<crate::ClipboardSnapshot>>,
    permission_statuses: Mutex<BTreeMap<Capability, PermissionStatus>>,
    permission_requests: Mutex<BTreeMap<Capability, PermissionStatus>>,
    conflicts: Mutex<BTreeSet<String>>,
    /// Call records, exposed for assertions.
    pub requested: Mutex<Vec<Capability>>,
    pub restores: Mutex<Vec<crate::ClipboardSnapshot>>,
    pub copies: Mutex<u32>,
    pub registered: Mutex<Vec<(ShortcutAction, String)>>,
    pub unregistered: Mutex<Vec<(ShortcutAction, String)>>,
    /// Registrations the OS currently holds, keyed by action and binding, so a
    /// test can see that a rebind released the old binding and kept the new one.
    pub live: Mutex<BTreeSet<(ShortcutAction, String)>>,
    pub captured: Mutex<Vec<Region>>,
    /// Hide list passed with each `capture_png`, so a test can see the app
    /// overlays that were excluded from the frame.
    pub captured_hide: Mutex<Vec<Vec<OverlayId>>>,
    /// When set, `capture_png` fails with this classified error.
    pub capture_failure: Option<CaptureError>,
    audio_devices: Mutex<BTreeMap<AudioSource, Vec<AudioDevice>>>,
    audio_frames: Mutex<BTreeMap<AudioSource, Vec<Vec<u8>>>>,
    /// When set, `start_capture` fails with this classified error.
    audio_capture_error: Mutex<Option<AudioCaptureError>>,
    /// When set, the live stream returns this error after delivering N frames.
    audio_stream_error_after: Mutex<Option<(usize, AudioCaptureError)>>,
    /// Call records for `start_capture`, exposed for assertions.
    pub audio_started: Mutex<Vec<(AudioSource, Option<String>)>>,
    /// Real-time delivery delay between frames (one PCM frame is 20 ms). The
    /// default keeps a recording alive like a real device; a test may drop it
    /// to zero to drive the write-buffer overrun deterministically.
    audio_frame_delay: Duration,
}

impl FakePlatform {
    pub fn new() -> Self {
        Self {
            displays: Mutex::new(DisplayLayout::default()),
            overlays: Mutex::new(Vec::new()),
            control: Mutex::new(ControlInfo::new(ControlKind::Unknown, None)),
            clipboard: Mutex::new(crate::ClipboardSnapshot::new(0, "", true)),
            on_copy: Mutex::new(None),
            permission_statuses: Mutex::new(BTreeMap::new()),
            permission_requests: Mutex::new(BTreeMap::new()),
            conflicts: Mutex::new(BTreeSet::new()),
            requested: Mutex::new(Vec::new()),
            restores: Mutex::new(Vec::new()),
            copies: Mutex::new(0),
            registered: Mutex::new(Vec::new()),
            unregistered: Mutex::new(Vec::new()),
            live: Mutex::new(BTreeSet::new()),
            captured: Mutex::new(Vec::new()),
            captured_hide: Mutex::new(Vec::new()),
            capture_failure: None,
            audio_devices: Mutex::new(BTreeMap::new()),
            audio_frames: Mutex::new(BTreeMap::new()),
            audio_capture_error: Mutex::new(None),
            audio_stream_error_after: Mutex::new(None),
            audio_started: Mutex::new(Vec::new()),
            audio_frame_delay: Duration::from_millis(20),
        }
    }

    pub fn with_capture_failure(mut self, error: CaptureError) -> Self {
        self.capture_failure = Some(error);
        self
    }

    /// The devices reported for one source.
    pub fn with_audio_devices(self, source: AudioSource, devices: Vec<AudioDevice>) -> Self {
        self.audio_devices.lock().unwrap().insert(source, devices);
        self
    }

    /// Synthetic 640-byte PCM frames delivered (cyclically) for one source.
    /// Each frame must be exactly [`crate::PCM_FRAME_BYTES`] bytes; the stream
    /// wraps them through `PcmFrame::from_bytes`.
    pub fn with_audio_frames(self, source: AudioSource, frames: Vec<Vec<u8>>) -> Self {
        self.audio_frames.lock().unwrap().insert(source, frames);
        self
    }

    /// Make `start_capture` fail with this classified error (e.g. a denied
    /// permission). The recording loop never sees a stream.
    pub fn with_audio_capture_error(self, error: AudioCaptureError) -> Self {
        *self.audio_capture_error.lock().unwrap() = Some(error);
        self
    }

    /// Make the live stream fail with `error` after delivering `after` frames,
    /// simulating a device that disappears mid-recording.
    pub fn with_audio_stream_error(self, after: usize, error: AudioCaptureError) -> Self {
        *self.audio_stream_error_after.lock().unwrap() = Some((after, error));
        self
    }

    /// Override the per-frame delivery delay. `Duration::ZERO` makes the stream
    /// deliver frames as fast as the loop pulls them, which fills the write
    /// buffer; the default keeps a recording real-time.
    pub fn with_audio_frame_delay(mut self, delay: Duration) -> Self {
        self.audio_frame_delay = delay;
        self
    }

    pub fn with_displays(self, displays: DisplayLayout) -> Self {
        *self.displays.lock().unwrap() = displays;
        self
    }

    pub fn with_overlays(self, overlays: Vec<OverlayWindow>) -> Self {
        *self.overlays.lock().unwrap() = overlays;
        self
    }

    pub fn with_control(self, control: ControlInfo) -> Self {
        *self.control.lock().unwrap() = control;
        self
    }

    pub fn with_clipboard(self, sequence: u64, text: &str, restorable: bool) -> Self {
        *self.clipboard.lock().unwrap() =
            crate::ClipboardSnapshot::new(sequence, text, restorable);
        self
    }

    /// The clipboard state that `synthesize_copy` installs.
    pub fn with_copy_result(self, sequence: u64, text: &str) -> Self {
        *self.on_copy.lock().unwrap() =
            Some(crate::ClipboardSnapshot::new(sequence, text, true));
        self
    }

    pub fn with_permission(self, capability: Capability, status: PermissionStatus) -> Self {
        self.permission_statuses
            .lock()
            .unwrap()
            .insert(capability, status);
        self
    }

    pub fn with_permission_request(self, capability: Capability, status: PermissionStatus) -> Self {
        self.permission_requests
            .lock()
            .unwrap()
            .insert(capability, status);
        self
    }

    /// Mark a binding as conflicting; `register` then fails with `HotkeyConflict`.
    pub fn with_conflict(self, binding: &str) -> Self {
        self.conflicts.lock().unwrap().insert(binding.to_owned());
        self
    }

    /// Change the clipboard at runtime (e.g. to simulate a user paste).
    pub fn set_clipboard(&self, sequence: u64, text: &str) {
        *self.clipboard.lock().unwrap() =
            crate::ClipboardSnapshot::new(sequence, text, true);
    }
}

impl Platform for FakePlatform {
    fn displays(&self) -> DisplayLayout {
        self.displays.lock().unwrap().clone()
    }

    fn overlays(&self) -> Vec<OverlayWindow> {
        self.overlays.lock().unwrap().clone()
    }

    fn capture(&self, region: Region, _hide: &[OverlayId]) -> Result<Screenshot, CaptureError> {
        self.captured.lock().unwrap().push(region);
        Ok(Screenshot {
            width: region.rect.width,
            height: region.rect.height,
            region,
        })
    }

    fn capture_png(
        &self,
        region: Region,
        hide: &[OverlayId],
    ) -> Result<CapturedFrame, CaptureError> {
        if let Some(reason) = &self.capture_failure {
            return Err(*reason);
        }
        self.captured.lock().unwrap().push(region);
        self.captured_hide
            .lock()
            .unwrap()
            .push(hide.to_vec());
        Ok(CapturedFrame {
            width: region.rect.width,
            height: region.rect.height,
            region,
            png: FIXTURE_PNG.to_vec(),
        })
    }

    fn focused_control(&self) -> ControlInfo {
        self.control.lock().unwrap().clone()
    }
}

impl ClipboardPlatform for FakePlatform {
    fn snapshot(&self) -> crate::ClipboardSnapshot {
        self.clipboard.lock().unwrap().clone()
    }

    fn restore(&self, snapshot: crate::ClipboardSnapshot) -> Result<(), CaptureError> {
        self.restores.lock().unwrap().push(snapshot.clone());
        *self.clipboard.lock().unwrap() = snapshot;
        Ok(())
    }

    fn synthesize_copy(&self) -> Result<(), CaptureError> {
        *self.copies.lock().unwrap() += 1;
        if let Some(next) = self.on_copy.lock().unwrap().clone() {
            *self.clipboard.lock().unwrap() = next;
        }
        Ok(())
    }
}

impl PermissionPlatform for FakePlatform {
    fn status(&self, capability: Capability) -> PermissionStatus {
        self.permission_statuses
            .lock()
            .unwrap()
            .get(&capability)
            .copied()
            .unwrap_or(PermissionStatus::Unknown)
    }

    fn request(&self, capability: Capability) -> PermissionStatus {
        self.requested.lock().unwrap().push(capability);
        let status = self
            .permission_requests
            .lock()
            .unwrap()
            .get(&capability)
            .copied()
            .unwrap_or(PermissionStatus::Granted);
        self.permission_statuses.lock().unwrap().insert(capability, status);
        status
    }
}

impl ShortcutPlatform for FakePlatform {
    fn register(&self, action: ShortcutAction, binding: &Accelerator) -> Result<(), CaptureError> {
        if self.conflicts.lock().unwrap().contains(binding.as_str()) {
            return Err(CaptureError::HotkeyConflict);
        }
        self.registered
            .lock()
            .unwrap()
            .push((action, binding.as_str().to_owned()));
        self.live
            .lock()
            .unwrap()
            .insert((action, binding.as_str().to_owned()));
        Ok(())
    }

    fn unregister(&self, action: ShortcutAction, binding: &Accelerator) {
        self.unregistered
            .lock()
            .unwrap()
            .push((action, binding.as_str().to_owned()));
        // Model the OS: release exactly the binding named, not every binding
        // the action ever held.
        self.live
            .lock()
            .unwrap()
            .remove(&(action, binding.as_str().to_owned()));
    }
}

impl AudioPlatform for FakePlatform {
    fn audio_devices(&self, source: AudioSource) -> Vec<AudioDevice> {
        self.audio_devices
            .lock()
            .unwrap()
            .get(&source)
            .cloned()
            .unwrap_or_default()
    }

    fn start_capture(
        &self,
        source: AudioSource,
        device_id: Option<&str>,
    ) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
        self.audio_started
            .lock()
            .unwrap()
            .push((source, device_id.map(str::to_owned)));
        if let Some(error) = *self.audio_capture_error.lock().unwrap() {
            return Err(error);
        }
        let frames = self
            .audio_frames
            .lock()
            .unwrap()
            .get(&source)
            .cloned()
            .unwrap_or_default();
        let error_after = *self.audio_stream_error_after.lock().unwrap();
        Ok(Box::new(FakeAudioStream {
            frames,
            index: 0,
            delivered: 0,
            error_after,
            frame_delay: self.audio_frame_delay,
            stopped: Arc::new(AtomicBool::new(false)),
        }))
    }
}

/// A scripted PCM stream. It delivers its frames cyclically (so a recording
/// stays alive until stopped) unless an injected error fires after N frames.
pub struct FakeAudioStream {
    frames: Vec<Vec<u8>>,
    index: usize,
    delivered: usize,
    error_after: Option<(usize, AudioCaptureError)>,
    frame_delay: Duration,
    stopped: Arc<AtomicBool>,
}

impl AudioStream for FakeAudioStream {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if let Some((after, error)) = self.error_after {
            if self.delivered >= after {
                return Err(error);
            }
        }
        let Some(bytes) = self.frames.get(self.index) else {
            return Ok(None);
        };
        if !self.frame_delay.is_zero() {
            std::thread::sleep(self.frame_delay);
        }
        self.index = (self.index + 1) % self.frames.len();
        self.delivered += 1;
        Ok(Some(PcmFrame::from_bytes(bytes.clone())))
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}
