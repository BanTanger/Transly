"""Region validation for burned-in subtitle sampling.

The region is a normalized axis-aligned box in display-workspace coordinates
(the same ``BBox`` shape the frozen contract uses). It is validated here before
any frame is sampled: an out-of-screen, degenerate or sub-minimum region is a
closed ``VL_HARDSUB_REGION_INVALID`` failure, never a fabricated empty cue.
"""

from __future__ import annotations

from dataclasses import dataclass

__all__ = [
    "MIN_REGION_HEIGHT_PX",
    "MIN_REGION_WIDTH_PX",
    "Region",
    "region_to_pixels",
    "validate_region",
]

# A region smaller than 64x24 pixels is unusable for subtitle recognition
# (docs/design/22-hardsub-ocr.md §2). The check only runs when the frame size
# is known; the normalized structural checks always run.
MIN_REGION_WIDTH_PX = 64
MIN_REGION_HEIGHT_PX = 24


@dataclass(frozen=True, slots=True)
class Region:
    """One normalized rectangle: ``0 <= x0 < x1 <= 1``, ``0 <= y0 < y1 <= 1``."""

    x0: float
    y0: float
    x1: float
    y1: float

    @property
    def width(self) -> float:
        return self.x1 - self.x0

    @property
    def height(self) -> float:
        return self.y1 - self.y0


def region_to_pixels(
    region: Region, width: int, height: int
) -> tuple[int, int, int, int]:
    """Map a normalized region to pixel coordinates inside ``width x height``."""

    return (
        round(region.x0 * width),
        round(region.y0 * height),
        round(region.x1 * width),
        round(region.y1 * height),
    )


def validate_region(
    region: Region,
    *,
    frame_width: int | None = None,
    frame_height: int | None = None,
) -> list[str]:
    """Return the reasons ``region`` is invalid, or an empty list when valid.

    Structural checks (out of screen, degenerate, non-finite) always run. The
    pixel-minimum check runs only when a frame size is supplied.
    """

    reasons: list[str] = []
    values = (region.x0, region.y0, region.x1, region.y1)
    if any(isinstance(value, bool) or not isinstance(value, (int, float)) for value in values):
        reasons.append("region coordinates must be numbers")
        return reasons
    if any(value != value for value in values):  # NaN
        reasons.append("region coordinates must be finite")
        return reasons
    if not (0.0 <= region.x0 < region.x1 <= 1.0 and 0.0 <= region.y0 < region.y1 <= 1.0):
        reasons.append("region must satisfy 0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1")
        return reasons
    if region.x1 <= 0.0 or region.x0 >= 1.0 or region.y1 <= 0.0 or region.y0 >= 1.0:
        reasons.append("region is entirely outside the screen")
        return reasons
    if frame_width is not None and frame_height is not None:
        px_x0, px_y0, px_x1, px_y1 = region_to_pixels(region, frame_width, frame_height)
        if (px_x1 - px_x0) < MIN_REGION_WIDTH_PX or (px_y1 - px_y0) < MIN_REGION_HEIGHT_PX:
            reasons.append(
                f"region is smaller than {MIN_REGION_WIDTH_PX}x{MIN_REGION_HEIGHT_PX} pixels"
            )
    return reasons
