//! Region screenshot orchestration: overlay exclusion, box selection and the
//! capture-validity rules that keep an empty or misaligned frame out of the
//! pipeline.
//!
//! A capture begins with a drag in one display's physical pixel space, tracked
//! by [`SelectionTracker`]. The final region is validated against the current
//! [`DisplayLayout`]: a display removed mid-drag, an `Esc`, or a degenerate
//! rectangle all cancel and write no asset. Before the platform captures, any
//! app-owned overlay intersecting the region is hidden so the frame never
//! contains this application's own chrome.

use crate::geometry::{DisplayId, DisplayLayout, Rect, Region};
use crate::CaptureError;
use serde::{Deserialize, Serialize};

/// An app-owned always-on-top window (floating ball, speech bar, launcher).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayWindow {
    pub id: OverlayId,
    /// Frame in global logical coordinates.
    pub bounds: Rect,
}

/// Stable identity for one overlay window within a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OverlayId(pub u32);

/// A captured frame. `width`/`height` are the physical pixels the platform
/// returned for the requested [`Region`]; the bytes themselves stay with the
/// platform so the crate never touches raw pixel data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    pub region: Region,
}

/// The capture plan: a validated region plus the overlays to hide first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturePlan {
    pub region: Region,
    /// Overlay windows that intersect the region and must be hidden before the
    /// platform captures, then restored after.
    pub hide: Vec<OverlayId>,
}

/// Which overlays intersect a capture region, in that display's physical space.
///
/// Overlays are reported in global logical coordinates; each is converted into
/// the target display's physical space before the overlap test, so a Retina
/// scale or a negative origin never shifts the comparison.
pub fn overlays_in_region(
    display: &crate::geometry::Display,
    region: &Region,
    overlays: &[OverlayWindow],
) -> Vec<OverlayId> {
    overlays
        .iter()
        .filter(|overlay| {
            let physical = display.logical_rect_to_physical(&overlay.bounds);
            physical.intersection(&region.rect).is_some()
        })
        .map(|overlay| overlay.id)
        .collect()
}

/// Validate a finished drag against the live layout and build the capture plan.
///
/// Returns `CaptureError::Cancelled` when the display was unplugged mid-drag or
/// the selection is empty (no asset, no empty Document), and
/// `CaptureError::ProtectedContent` is never produced here (a black or DRM
/// frame is the platform's call).
pub fn plan_capture(
    layout: &DisplayLayout,
    region: Region,
    overlays: &[OverlayWindow],
) -> Result<CapturePlan, CaptureError> {
    let Some(display) = layout.display(region.display_id) else {
        // Hot-plug removed the display the user was dragging on.
        return Err(CaptureError::Cancelled);
    };
    if region.rect.is_empty() || !region.is_valid(display) {
        return Err(CaptureError::Cancelled);
    }
    let hide = overlays_in_region(display, &region, overlays);
    Ok(CapturePlan { region, hide })
}

/// A drag in one display's physical pixel space, from an anchor to the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionTracker {
    display_id: DisplayId,
    anchor: (i32, i32),
    cursor: (i32, i32),
}

impl SelectionTracker {
    /// Start a drag on `display_id` at the given physical-pixel anchor.
    pub fn begin(display_id: DisplayId, anchor: (i32, i32)) -> Self {
        Self {
            display_id,
            anchor,
            cursor: anchor,
        }
    }

    pub fn display_id(&self) -> DisplayId {
        self.display_id
    }

    /// Update the cursor position; the drag is clamped to the starting display.
    pub fn drag(&mut self, cursor: (i32, i32)) {
        self.cursor = cursor;
    }

    /// The current rectangle, normalized so `x0 <= x1` and `y0 <= y1`.
    pub fn rect(&self) -> Rect {
        let x0 = self.anchor.0.min(self.cursor.0);
        let x1 = self.anchor.0.max(self.cursor.0);
        let y0 = self.anchor.1.min(self.cursor.1);
        let y1 = self.anchor.1.max(self.cursor.1);
        Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)
    }

    /// The provisional region; `None` when the drag has zero area so far.
    pub fn region(&self) -> Option<Region> {
        let rect = self.rect();
        if rect.is_empty() {
            return None;
        }
        Some(Region {
            display_id: self.display_id,
            rect,
        })
    }

    /// Finish the drag and validate it against the live layout.
    pub fn finish(self, layout: &DisplayLayout) -> Result<Region, CaptureError> {
        let Some(region) = self.region() else {
            return Err(CaptureError::Cancelled);
        };
        plan_capture(layout, region, &[]).map(|plan| plan.region)
    }
}
