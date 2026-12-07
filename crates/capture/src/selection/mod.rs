//! AX/UIA selection reading with password-field and secure-window refusal.
//!
//! The reader never simulates a copy key by itself: it only reads the focused
//! control's selection through the accessibility bridge, and it refuses to read
//! a password control, a higher-privilege window, or a control whose kind
//! cannot be determined (that case is not treated as safe text — the caller
//! falls back to a manual copy or an explicit box selection).

use crate::CaptureError;

/// What the accessibility bridge reports for the focused control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    /// An editable single-line field.
    TextField,
    /// An editable multi-line field.
    TextArea,
    /// A password or otherwise masked field: never read.
    Password,
    /// The window is a secure desktop / higher-privilege process (UIPI): never
    /// read, never injected into.
    SecureWindow,
    /// A control that exposes no readable selection (canvas, image, menu).
    Unsupported,
    /// The control kind could not be determined.
    Unknown,
}

/// The focused control snapshot the platform hands to the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlInfo {
    pub kind: ControlKind,
    /// The control's current selected text, if the bridge reports one.
    pub selected_text: Option<String>,
    /// The window is elevated or a secure desktop; any access is refused.
    pub elevated: bool,
}

impl ControlInfo {
    pub fn new(kind: ControlKind, selected_text: Option<String>) -> Self {
        Self {
            kind,
            selected_text,
            elevated: false,
        }
    }

    pub fn elevated(mut self) -> Self {
        self.elevated = true;
        self
    }
}

/// Whether automatic selection ("select then show") may read this control.
///
/// Only a recognized, non-masked editable control is eligible for the automatic
/// event path; everything else requires an explicit user action.
pub fn auto_selection_allowed(info: &ControlInfo) -> bool {
    matches!(info.kind, ControlKind::TextField | ControlKind::TextArea) && !info.elevated
}

/// Read the focused selection, applying the refusal rules.
///
/// - A password, secure window, or elevated window is [`CaptureError::ProtectedContent`].
/// - A recognized editable control with a non-empty selection returns its text.
/// - Anything else (empty selection, unsupported or unknown control) is
///   [`CaptureError::SelectionUnavailable`], so an unknown control is never
///   mistaken for safe text.
pub fn read_selection(info: &ControlInfo) -> Result<String, CaptureError> {
    if info.elevated {
        return Err(CaptureError::ProtectedContent);
    }
    match info.kind {
        ControlKind::Password | ControlKind::SecureWindow => Err(CaptureError::ProtectedContent),
        ControlKind::TextField | ControlKind::TextArea => match &info.selected_text {
            Some(text) if !text.trim().is_empty() => Ok(text.clone()),
            _ => Err(CaptureError::SelectionUnavailable),
        },
        // An unknown or unsupported control is never treated as safe text.
        ControlKind::Unsupported | ControlKind::Unknown => Err(CaptureError::SelectionUnavailable),
    }
}
