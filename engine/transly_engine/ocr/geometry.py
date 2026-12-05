"""Normalized geometry: bbox from polygon, pixel to page coordinates.

All coordinates are normalized to the upright page (top-left origin, ``0..1``).
The only tolerance allowed is the 1e-6 boundary clip from
``docs/design/15-data-model.md`` §2.5; anything further out of range is
``INVALID_GEOMETRY`` and never silently clamped.
"""

from __future__ import annotations

import math

from .types import Bbox, Polygon

__all__ = [
    "BOUNDARY_TOLERANCE",
    "GeometryError",
    "bbox_of",
    "is_clockwise",
    "normalize_polygon",
    "polygon_area",
    "validate_polygon",
]

BOUNDARY_TOLERANCE = 1e-6
MIN_POLYGON_POINTS = 3
MAX_POLYGON_POINTS = 512


class GeometryError(ValueError):
    """A polygon cannot be a normalized clockwise region."""


def polygon_area(polygon: Polygon) -> float:
    """Twice the signed area of a polygon (shoelace); positive = clockwise."""

    count = len(polygon)
    total = 0.0
    for index in range(count):
        x0, y0 = polygon[index]
        x1, y1 = polygon[(index + 1) % count]
        total += x0 * y1 - x1 * y0
    return total / 2.0


def is_clockwise(polygon: Polygon) -> bool:
    """True when the polygon is wound clockwise (positive signed area)."""

    return polygon_area(polygon) > 0.0


def bbox_of(polygon: Polygon) -> Bbox:
    """Axis-aligned bounding box of a polygon: ``(x0, y0, x1, y1)``."""

    xs = [point[0] for point in polygon]
    ys = [point[1] for point in polygon]
    return (min(xs), min(ys), max(xs), max(ys))


def _clip(value: float) -> float:
    """Clip one coordinate with the 1e-6 tolerance only; else reject."""

    if value < -BOUNDARY_TOLERANCE or value > 1.0 + BOUNDARY_TOLERANCE:
        raise GeometryError(f"coordinate {value!r} is outside [0, 1]")
    return 0.0 if value < 0.0 else (1.0 if value > 1.0 else value)


def validate_polygon(polygon: Polygon) -> Polygon:
    """Return the polygon when it is a valid normalized clockwise region.

    Rejects fewer than three points, more than 512 points, a non-clockwise
    winding, a degenerate (zero-area) region and any coordinate that crosses the
    ``[0, 1]`` range by more than the tolerance.
    """

    if not isinstance(polygon, (tuple, list)):
        raise GeometryError("polygon must be a sequence of points")
    if len(polygon) < MIN_POLYGON_POINTS:
        raise GeometryError("polygon must have at least three points")
    if len(polygon) > MAX_POLYGON_POINTS:
        raise GeometryError("polygon exceeds 512 points")
    clipped = tuple((_clip(float(x)), _clip(float(y))) for x, y in polygon)
    if math.isclose(polygon_area(clipped), 0.0, abs_tol=1e-12):
        raise GeometryError("polygon is collinear or zero-area")
    if not is_clockwise(clipped):
        raise GeometryError("polygon must be clockwise")
    return clipped


def normalize_polygon(
    polygon_px: Polygon,
    *,
    width: int,
    height: int,
    crop_offset: tuple[int, int] = (0, 0),
    flip_y: bool = False,
) -> Polygon:
    """Normalize a pixel-space polygon to the upright page.

    ``crop_offset`` adds back an OCR crop origin before normalization (§2.5.3);
    ``flip_y`` re-flips a bottom-origin space (PDF) to a top-left origin.
    """

    if width <= 0 or height <= 0:
        raise GeometryError("page dimensions must be positive")
    offset_x, offset_y = crop_offset
    points: list[tuple[float, float]] = [
        (float(x) + offset_x, float(y) + offset_y) for x, y in polygon_px
    ]
    if flip_y:
        # Flipping the vertical axis reverses the winding; reverse the point
        # order so the result stays clockwise in top-left-origin space.
        points = [(px, float(height) - py) for px, py in points][::-1]
    normalized: list[tuple[float, float]] = [
        (px / float(width), py / float(height)) for px, py in points
    ]
    return validate_polygon(tuple(normalized))
