//! Clipboard snapshot, copy assist and compare-and-restore.
//!
//! Clipboard assist snapshots every recoverable format, records the change
//! sequence, injects the platform copy key, then reads the new text. The
//! original content is restored only while the sequence is still the one our
//! copy produced; if the user copied something else in the meantime the
//! original is left alone (never overwrite a newer user paste).

use crate::CaptureError;
use serde::{Deserialize, Serialize};

/// A point-in-time clipboard snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSnapshot {
    /// The OS change count / sequence number for the clipboard contents.
    pub sequence: u64,
    /// The UTF-8 text currently on the clipboard, if any.
    pub text: String,
    /// Whether every recoverable format could be snapshotted. When `false`, no
    /// copy key is injected: the caller asks the user to copy manually instead.
    pub restorable: bool,
}

impl ClipboardSnapshot {
    pub fn new(sequence: u64, text: impl Into<String>, restorable: bool) -> Self {
        Self {
            sequence,
            text: text.into(),
            restorable,
        }
    }
}

/// Read text via copy assist, restoring the original clipboard only while the
/// user has not replaced it in the meantime.
///
/// Returns the copied text. The original clipboard is restored only when the
/// sequence is unchanged at restore time; a user update yields
/// [`CaptureError::ClipboardChanged`] and leaves the clipboard untouched. No
/// change within `wait`, an unrecoverable snapshot, or an empty copy result
/// yields [`CaptureError::SelectionUnavailable`].
pub fn assist<P: ClipboardPlatform + ?Sized>(
    platform: &P,
    clock: &dyn crate::Clock,
    wait: std::time::Duration,
) -> Result<String, CaptureError> {
    let before = platform.snapshot();
    if !before.restorable {
        // Any unrecoverable format means we must not inject a copy key.
        return Err(CaptureError::SelectionUnavailable);
    }
    platform.synthesize_copy()?;

    let deadline = clock.now_millis().saturating_add(wait.as_millis() as u64);
    loop {
        let now = clock.now_millis();
        if now >= deadline {
            return Err(CaptureError::SelectionUnavailable);
        }
        let after = platform.snapshot();
        if after.sequence != before.sequence {
            if after.text.trim().is_empty() {
                return Err(CaptureError::SelectionUnavailable);
            }
            // Compare-and-restore: only restore while the user has not pasted
            // over our copy.
            let at_restore = platform.snapshot();
            if !should_restore(&after, &at_restore) {
                return Err(CaptureError::ClipboardChanged);
            }
            platform.restore(before)?;
            return Ok(after.text);
        }
        clock.sleep(std::time::Duration::from_millis(10));
    }
}

/// Whether the original clipboard may be restored.
///
/// `after_copy` is the snapshot our copy produced; `at_restore` is the snapshot
/// observed immediately before restoring. Restore only while the sequence is
/// unchanged — the user updating the clipboard after our copy leaves it alone.
pub fn should_restore(after_copy: &ClipboardSnapshot, at_restore: &ClipboardSnapshot) -> bool {
    after_copy.sequence == at_restore.sequence
}

/// The OS clipboard surface needed by copy assist.
pub trait ClipboardPlatform: Send + Sync {
    /// Snapshot the recoverable clipboard.
    fn snapshot(&self) -> ClipboardSnapshot;
    /// Restore a prior snapshot.
    fn restore(&self, snapshot: ClipboardSnapshot) -> Result<(), CaptureError>;
    /// Inject the platform copy key (Cmd/Ctrl+C).
    fn synthesize_copy(&self) -> Result<(), CaptureError>;
}
