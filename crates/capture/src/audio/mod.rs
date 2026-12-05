//! Audio capture seam: system-audio loopback and explicit microphone input.
//!
//! The shipped app talks to Screen Capture Kit / CoreAudio (macOS) and WASAPI
//! loopback / capture (Windows); this crate is `#![deny(unsafe_code)]` at the
//! root, so that FFI lives behind the [`AudioPlatform`] trait implemented by the
//! app host. Tests and the non-interactive driver inject
//! [`crate::fixture::FakePlatform`] with synthetic PCM frames, so every
//! behaviour except the real device read is verifiable here.
//!
//! The one frozen stream format every producer normalizes to (from
//! `docs/design/20-desktop-integration.md` §4): 16 kHz, mono, signed 16-bit
//! little-endian, 20 ms per frame (320 samples = 640 bytes).

/// One 20 ms PCM frame (16 kHz mono s16le), exactly 640 bytes.
pub const PCM_FRAME_BYTES: usize = 640;
/// Frame duration in milliseconds.
pub const PCM_FRAME_MILLIS: u64 = 20;
/// Sample rate every producer resamples to.
pub const PCM_SAMPLE_RATE: u32 = 16_000;

use serde::{Deserialize, Serialize};

/// The two audio sources the recording surface can capture. `system_audio` is
/// the OS loopback (SCK / WASAPI loopback); `microphone` is an explicit input
/// device. A denied system-audio source never falls back to the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSource {
    SystemAudio,
    Microphone,
}

impl AudioSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SystemAudio => "system_audio",
            Self::Microphone => "microphone",
        }
    }
}

/// One capturable input device for a source. The id is opaque to the app and
/// meaningful only to the platform; `label` is the human-facing name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub label: String,
}

impl AudioDevice {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

/// One normalized PCM frame. `PcmFrame::try_from` enforces the 640-byte length
/// so a producer can never hand the recording loop a partial or oversized frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcmFrame(Vec<u8>);

impl PcmFrame {
    /// Wrap already-normalized 640 bytes without re-checking the length.
    ///
    /// Only the fixture and the platform layer call this after producing a
    /// frame from the OS; everything else goes through [`PcmFrame::try_from`].
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        debug_assert_eq!(bytes.len(), PCM_FRAME_BYTES);
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl TryFrom<Vec<u8>> for PcmFrame {
    type Error = &'static str;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        if bytes.len() != PCM_FRAME_BYTES {
            return Err("PCM_FRAME_BYTES");
        }
        Ok(Self(bytes))
    }
}

/// A capture failure, classified at the platform boundary. The command layer
/// maps each variant to a frozen transport code and a stable message key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCaptureError {
    /// The user denied, or the OS blocked, the required audio capability.
    PermissionDenied,
    /// The device disappeared mid-recording (unplugged, revoked).
    DeviceLost,
    /// The platform has no implementation for this source on this OS.
    Unsupported,
    /// An unexpected platform failure.
    Internal,
}

/// A live capture session delivering normalized PCM frames.
///
/// The recording loop pulls frames with [`AudioStream::next_frame`]. `Ok(None)`
/// means no frame is available right now (an idle poll, not a device loss), so
/// the caller keeps polling and re-checks its stop flag. A device that truly
/// disappears returns [`AudioCaptureError::DeviceLost`]. [`AudioStream::stop`]
/// releases the device.
pub trait AudioStream: Send {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError>;
    fn stop(&mut self);
}

/// The OS audio-capture surface.
///
/// One implementation backs the shipped app (SCK/CoreAudio on macOS, WASAPI on
/// Windows); the fixture backs tests and the driver. On an OS/build without an
/// implementation every call is classified [`AudioCaptureError::Unsupported`],
/// never a fabricated frame.
pub trait AudioPlatform: Send + Sync {
    /// The devices capturable for `source`. The loopback device for
    /// `SystemAudio`, the input devices for `Microphone`.
    fn audio_devices(&self, source: AudioSource) -> Vec<AudioDevice>;

    /// Begin capturing `source`, optionally pinning one `device_id` from
    /// [`Self::audio_devices`]. Capture only starts here, never before the user
    /// action that called it.
    fn start_capture(
        &self,
        source: AudioSource,
        device_id: Option<&str>,
    ) -> Result<Box<dyn AudioStream>, AudioCaptureError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rejects_wrong_length() {
        assert!(PcmFrame::try_from(vec![0u8; 639]).is_err());
        assert!(PcmFrame::try_from(vec![0u8; 641]).is_err());
        assert!(PcmFrame::try_from(vec![0u8; PCM_FRAME_BYTES]).is_ok());
    }

    #[test]
    fn frame_round_trips_bytes() {
        let mut bytes = vec![0u8; PCM_FRAME_BYTES];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let frame = PcmFrame::try_from(bytes.clone()).expect("valid frame");
        assert_eq!(frame.as_bytes(), &bytes[..]);
        assert_eq!(frame.into_bytes(), bytes);
    }

    #[test]
    fn source_names_are_frozen() {
        assert_eq!(AudioSource::SystemAudio.as_str(), "system_audio");
        assert_eq!(AudioSource::Microphone.as_str(), "microphone");
    }
}
