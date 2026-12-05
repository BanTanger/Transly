"""Normalized geometry: scaling invariance, bbox, clockwise validation."""

from __future__ import annotations

import pytest

from transly_engine.ocr.geometry import (
    GeometryError,
    bbox_of,
    is_clockwise,
    normalize_polygon,
    validate_polygon,
)

# A clockwise rectangle in pixel space (top-left -> top-right -> bottom-right -> bottom-left).
RECT = ((100, 50), (200, 50), (200, 250), (100, 250))


def test_bbox_is_the_axis_aligned_envelope():
    assert bbox_of(RECT) == (100.0, 50.0, 200.0, 250.0)


def test_normalization_divides_by_page_size():
    polygon = normalize_polygon(RECT, width=1000, height=500)
    assert polygon == ((0.1, 0.1), (0.2, 0.1), (0.2, 0.5), (0.1, 0.5))


def test_bbox_is_invariant_under_page_scaling():
    # The same source region rendered at two resolutions must normalize to the
    # same bbox, so a display scale change never alters stored geometry.
    small = normalize_polygon(RECT, width=1000, height=500)
    scaled = normalize_polygon(
        tuple((x * 3, y * 3) for x, y in RECT), width=3000, height=1500
    )
    assert bbox_of(small) == bbox_of(scaled)


def test_crop_offset_is_added_back_before_normalization():
    # An OCR crop of (50, 25) inside a larger page shifts the origin back.
    polygon = normalize_polygon(
        RECT, width=1000, height=500, crop_offset=(50, 25)
    )
    assert bbox_of(polygon) == (0.15, 0.15, 0.25, 0.55)


def test_flip_y_reorients_a_bottom_origin_space():
    polygon = normalize_polygon(
        ((100, 50), (200, 50), (200, 250), (100, 250)),
        width=1000,
        height=500,
        flip_y=True,
    )
    # Bottom origin: y=50 near the bottom maps to 0.9, y=250 maps to 0.5.
    assert bbox_of(polygon) == (0.1, 0.5, 0.2, 0.9)


# A clockwise rectangle in normalized space.
CW_RECT = ((0.1, 0.1), (0.2, 0.1), (0.2, 0.5), (0.1, 0.5))


def test_clockwise_rectangle_is_accepted():
    assert is_clockwise(CW_RECT)
    validate_polygon(CW_RECT)


def test_counterclockwise_rectangle_is_rejected():
    with pytest.raises(GeometryError, match="clockwise"):
        validate_polygon(((0.1, 0.1), (0.1, 0.5), (0.2, 0.5), (0.2, 0.1)))


def test_fewer_than_three_points_is_rejected():
    with pytest.raises(GeometryError, match="three"):
        validate_polygon(((0.0, 0.0), (1.0, 1.0)))


def test_collinear_polygon_is_rejected():
    with pytest.raises(GeometryError, match="collinear|zero-area"):
        validate_polygon(((0.0, 0.0), (0.5, 0.0), (1.0, 0.0)))


def test_out_of_range_coordinate_is_rejected_not_clamped():
    with pytest.raises(GeometryError, match="outside"):
        validate_polygon(((0.0, 0.0), (2.0, 0.0), (2.0, 2.0)))


def test_boundary_tolerance_clips_only_within_tolerance():
    # 5e-7 beyond 1.0 is inside the 1e-6 tolerance and clips to 1.0.
    polygon = validate_polygon(
        ((0.0, 0.0), (1.0000005, 0.0), (1.0000005, 1.0), (0.0, 1.0))
    )
    assert bbox_of(polygon) == (0.0, 0.0, 1.0, 1.0)
