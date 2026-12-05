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
/// returned for the requested [`Region`]; the raw pixel data never leaves the
/// platform through this metadata-only view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    pub region: Region,
}

/// A captured frame encoded as a PNG file, for the OCR stage that needs the
/// actual pixels. The platform encodes it (ImageIO on macOS) so the crate still
/// owns no image codec; an OS without one reports
/// [`crate::CaptureError::Unsupported`] instead of fabricating bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub region: Region,
    pub png: Vec<u8>,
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
/// the target display's physical space with outward rounding before the overlap
/// test, so a Retina scale, a negative origin or a fractional DPI (e.g. 1.25)
/// never leaves a sub-pixel sliver of the overlay un-hidden.
pub fn overlays_in_region(
    display: &crate::geometry::Display,
    region: &Region,
    overlays: &[OverlayWindow],
) -> Vec<OverlayId> {
    overlays
        .iter()
        .filter(|overlay| {
            let physical = display.logical_rect_to_physical_outer(&overlay.bounds);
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
    /// The starting display's physical bounds; the cursor is clamped inside.
    bounds: Rect,
    anchor: (i32, i32),
    cursor: (i32, i32),
}

impl SelectionTracker {
    /// Start a drag on `display` at the given physical-pixel anchor.
    pub fn begin(display: &crate::geometry::Display, anchor: (i32, i32)) -> Self {
        Self {
            display_id: display.id,
            bounds: display.physical_bounds(),
            anchor,
            cursor: anchor,
        }
    }

    pub fn display_id(&self) -> DisplayId {
        self.display_id
    }

    /// Update the cursor position, clamped to the starting display: a drag that
    /// crosses onto another display is pinned at the starting display's edge
    /// (design §4), never leaving the panel or silently moving the capture.
    pub fn drag(&mut self, cursor: (i32, i32)) {
        let x = cursor.0.clamp(0, self.bounds.right());
        let y = cursor.1.clamp(0, self.bounds.bottom());
        self.cursor = (x, y);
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

    /// `Esc` during the drag: cancel explicitly. Distinct from a degenerate
    /// rectangle or an unplugged display, and always cancels without writing
    /// an asset or an empty Document.
    pub fn cancel(self) -> Result<Region, CaptureError> {
        Err(CaptureError::Cancelled)
    }
}
