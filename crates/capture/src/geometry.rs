//! Per-display coordinate spaces, negative origins, DPI scaling and hot-plug.
//!
//! Every physical display reports its frame in the *global logical* coordinate
//! space, where the primary display sits at the origin and neighbours may start
//! at negative coordinates (a monitor left of the primary, for example). A
//! `scale` factor separates logical points from physical pixels: a
//! `5120 x 2880` physical Retina panel is a `2560 x 1440` logical frame at
//! scale `2`. Box selection is tracked in one display's *physical* pixels with
//! that display's top-left as `(0, 0)`; the capture layer converts back to
//! logical space only where an OS capture API demands it.

use serde::{Deserialize, Serialize};

/// A stable identifier for one physical display within a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DisplayId(pub u32);

impl std::fmt::Display for DisplayId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// An axis-aligned integer rectangle. `x`/`y` may be negative (a frame left of
/// or above the primary); `width`/`height` are strictly positive unless empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    /// `true` when either dimension is zero: nothing to capture.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// The overlapping sub-rectangle, or `None` when the two do not intersect.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            return None;
        }
        Some(Rect::new(x, y, (right - x) as u32, (bottom - y) as u32))
    }

    /// Shrink this rectangle into `bounds`; `None` when nothing survives.
    pub fn clamped_to(&self, bounds: &Rect) -> Option<Rect> {
        self.intersection(bounds)
    }
}

/// One physical display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub id: DisplayId,
    /// Frame in global logical coordinates; the origin may be negative.
    pub bounds: Rect,
    /// Logical point to physical pixel factor, e.g. `2.0` on a Retina panel.
    pub scale: f64,
    pub primary: bool,
}

impl Display {
    /// The display's full frame in its own physical pixel space, top-left at
    /// the origin.
    pub fn physical_bounds(&self) -> Rect {
        Rect::new(
            0,
            0,
            (self.bounds.width as f64 * self.scale).round() as u32,
            (self.bounds.height as f64 * self.scale).round() as u32,
        )
    }

    /// Map a global logical point to this display's local physical pixel space.
    pub fn logical_to_physical(&self, x: i32, y: i32) -> (i32, i32) {
        let px = ((x - self.bounds.x) as f64 * self.scale).round() as i32;
        let py = ((y - self.bounds.y) as f64 * self.scale).round() as i32;
        (px, py)
    }

    /// Map a local physical point back to global logical coordinates.
    pub fn physical_to_logical(&self, x: i32, y: i32) -> (i32, i32) {
        let lx = self.bounds.x + (x as f64 / self.scale).round() as i32;
        let ly = self.bounds.y + (y as f64 / self.scale).round() as i32;
        (lx, ly)
    }

    /// Convert a global logical rectangle into this display's local physical
    /// pixel space.
    pub fn logical_rect_to_physical(&self, rect: &Rect) -> Rect {
        let (x, y) = self.logical_to_physical(rect.x, rect.y);
        Rect::new(
            x,
            y,
            (rect.width as f64 * self.scale).round() as u32,
            (rect.height as f64 * self.scale).round() as u32,
        )
    }

    /// Convert a global logical rectangle into this display's local physical
    /// pixel space, rounding the origin *down* and the far edges *up* so the
    /// physical rectangle covers the whole logical extent.
    ///
    /// At a fractional scale (e.g. `1.25`) rounding the origin and width
    /// separately can leave a sub-pixel sliver uncovered: a logical edge at
    /// `12.5` rounds to `13` while the pixel column `12` is still touched.
    /// Rounding outward guarantees the overlap test in `overlays_in_region`
    /// never misses a partially covered pixel.
    pub fn logical_rect_to_physical_outer(&self, rect: &Rect) -> Rect {
        let min_x = ((rect.x - self.bounds.x) as f64 * self.scale).floor() as i32;
        let min_y = ((rect.y - self.bounds.y) as f64 * self.scale).floor() as i32;
        let max_x = ((rect.right() - self.bounds.x) as f64 * self.scale).ceil() as i32;
        let max_y = ((rect.bottom() - self.bounds.y) as f64 * self.scale).ceil() as i32;
        Rect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0) as u32,
            (max_y - min_y).max(0) as u32,
        )
    }

    /// Clamp a display-local physical rectangle into the display's physical
    /// bounds; `None` when the selection lies entirely off the panel.
    pub fn clamp_physical(&self, rect: &Rect) -> Option<Rect> {
        rect.clamped_to(&self.physical_bounds())
    }
}

/// A box selection in one display's physical pixel space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub display_id: DisplayId,
    /// Physical pixels, origin at the display's top-left `(0, 0)`.
    pub rect: Rect,
}

impl Region {
    /// A region must be non-empty and fully inside its display.
    pub fn is_valid(&self, display: &Display) -> bool {
        !self.rect.is_empty() && self.rect.x >= 0 && self.rect.y >= 0
            && self.rect.right() <= display.physical_bounds().right()
            && self.rect.bottom() <= display.physical_bounds().bottom()
    }
}

/// The set of displays that make up one desktop.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayLayout {
    displays: Vec<Display>,
}

impl DisplayLayout {
    pub fn new(displays: Vec<Display>) -> Self {
        Self { displays }
    }

    pub fn displays(&self) -> &[Display] {
        &self.displays
    }

    pub fn is_empty(&self) -> bool {
        self.displays.is_empty()
    }

    /// The primary display, falling back to the first when none is marked.
    pub fn primary(&self) -> Option<&Display> {
        self.displays
            .iter()
            .find(|display| display.primary)
            .or_else(|| self.displays.first())
    }

    pub fn display(&self, id: DisplayId) -> Option<&Display> {
        self.displays.iter().find(|display| display.id == id)
    }

    /// The display whose global logical frame contains `(x, y)`.
    pub fn display_at(&self, x: i32, y: i32) -> Option<&Display> {
        self.displays
            .iter()
            .find(|display| display.bounds.contains(x, y))
    }

    /// Displays present in `previous` but absent here (a hot-plug removal).
    pub fn removed_since(&self, previous: &DisplayLayout) -> Vec<DisplayId> {
        previous
            .displays
            .iter()
            .filter(|old| self.display(old.id).is_none())
            .map(|old| old.id)
            .collect()
    }
}
