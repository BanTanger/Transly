//! Explicit permission-timing state machine.
//!
//! Permissions are requested only from a user action, and a denial is sticky
//! for the session: the tracker remembers every capability it has already asked
//! about and never re-opens a system prompt for a denied, restricted or
//! unsupported capability. The OS prompt is opened at most once per capability
//! per session.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A native capability the app may request. Audio capabilities are owned by
/// later tickets; the capture surface only ever requests the first three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// macOS Screen Capture Kit / Windows Graphics Capture.
    ScreenCapture,
    /// macOS AX / Windows UIA accessibility bridge.
    Accessibility,
    /// macOS listen-event tap for the opt-in "select then show" mode.
    InputMonitoring,
    SystemAudio,
    Microphone,
}

/// The resolved state of one capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionStatus {
    Unknown,
    NotRequired,
    Granted,
    Denied,
    Restricted,
    RestartRequired,
    Unsupported,
}

/// The Windows permission mapping, kept pure and platform-independent so the
/// mapping is testable on any host. WASAPI capture and loopback need no
/// pre-granted permission, so the two audio capabilities are
/// [`PermissionStatus::NotRequired`]; the visual capabilities (Graphics Capture
/// / UIA / input monitoring) land with their own ticket and stay
/// [`PermissionStatus::Unsupported`] until then.
pub(crate) fn windows_permission_status(capability: Capability) -> PermissionStatus {
    match capability {
        Capability::Microphone | Capability::SystemAudio => PermissionStatus::NotRequired,
        Capability::ScreenCapture | Capability::Accessibility | Capability::InputMonitoring => {
            PermissionStatus::Unsupported
        }
    }
}

/// Tracks per-session permission state and guarantees a single prompt attempt.
#[derive(Clone, Debug, Default)]
pub struct PermissionTracker {
    states: BTreeMap<Capability, PermissionStatus>,
    asked: BTreeSet<Capability>,
}

impl PermissionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// The current (possibly unknown) status for a capability.
    pub fn status(&self, capability: Capability) -> PermissionStatus {
        self.states
            .get(&capability)
            .copied()
            .unwrap_or(PermissionStatus::Unknown)
    }

    /// A snapshot of every capability's status, for the state command.
    pub fn snapshot(&self) -> BTreeMap<Capability, PermissionStatus> {
        self.states.clone()
    }

    /// Refresh the status from the platform without asking the user.
    ///
    /// A terminal answer — `Denied`, `Restricted`, `RestartRequired` or
    /// `Unsupported` — is never downgraded by a re-read: a denial is sticky
    /// for the session, so a platform that still reports `Unknown` for a
    /// capability we already resolved must not erase the remembered denial.
    pub fn refresh<P: PermissionPlatform + ?Sized>(&mut self, platform: &P) {
        for capability in [
            Capability::ScreenCapture,
            Capability::Accessibility,
            Capability::InputMonitoring,
            Capability::SystemAudio,
            Capability::Microphone,
        ] {
            if is_sticky(self.status(capability)) {
                continue;
            }
            self.states
                .insert(capability, platform.status(capability));
        }
    }

    /// Ask the OS for a capability, exactly once per session.
    ///
    /// The current OS status is read first: a denied, restricted,
    /// restart-required, unsupported, granted or not-required capability is
    /// never prompted. Only an `Unknown` state opens the prompt, and only once
    /// per session, so the OS dialog cannot loop. A capability we already
    /// asked about is final for the session: the remembered answer is returned
    /// without touching the platform, so a `Denied` cannot flip back to
    /// `Unknown`.
    pub fn request<P: PermissionPlatform + ?Sized>(
        &mut self,
        platform: &P,
        capability: Capability,
    ) -> PermissionStatus {
        // Already asked: the answer is final for the session.
        if self.asked.contains(&capability) {
            return self.status(capability);
        }
        let status = platform.status(capability);
        self.states.insert(capability, status);
        match status {
            PermissionStatus::Granted
            | PermissionStatus::NotRequired
            | PermissionStatus::Denied
            | PermissionStatus::Restricted
            | PermissionStatus::RestartRequired
            | PermissionStatus::Unsupported => status,
            PermissionStatus::Unknown => {
                self.asked.insert(capability);
                let granted = platform.request(capability);
                self.states.insert(capability, granted);
                granted
            }
        }
    }
}

/// A terminal answer that must survive a `refresh`: it can only change through
/// an explicit user action (or a restart), never by re-reading the platform.
fn is_sticky(status: PermissionStatus) -> bool {
    matches!(
        status,
        PermissionStatus::Denied
            | PermissionStatus::Restricted
            | PermissionStatus::RestartRequired
            | PermissionStatus::Unsupported
    )
}

/// The OS permission surface the tracker drives.
pub trait PermissionPlatform: Send + Sync {
    fn status(&self, capability: Capability) -> PermissionStatus;
    fn request(&self, capability: Capability) -> PermissionStatus;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two audio capabilities are `NotRequired` on Windows (WASAPI has no
    /// pre-granted permission); the visual capabilities stay `Unsupported`
    /// until their own ticket lands.
    #[test]
    fn windows_audio_capabilities_are_not_required_and_visual_ones_unsupported() {
        assert_eq!(
            windows_permission_status(Capability::Microphone),
            PermissionStatus::NotRequired
        );
        assert_eq!(
            windows_permission_status(Capability::SystemAudio),
            PermissionStatus::NotRequired
        );
        assert_eq!(
            windows_permission_status(Capability::ScreenCapture),
            PermissionStatus::Unsupported
        );
        assert_eq!(
            windows_permission_status(Capability::Accessibility),
            PermissionStatus::Unsupported
        );
        assert_eq!(
            windows_permission_status(Capability::InputMonitoring),
            PermissionStatus::Unsupported
        );
    }
}
