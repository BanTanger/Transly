"""Region validation: out-of-screen, degenerate and sub-minimum boxes."""

from __future__ import annotations

from transly_engine.hardsub import (
    MIN_REGION_HEIGHT_PX,
    MIN_REGION_WIDTH_PX,
    Region,
    region_to_pixels,
    validate_region,
)


def test_valid_region_has_no_reasons():
    assert validate_region(Region(0.1, 0.8, 0.9, 0.95)) == []


def test_degenerate_region_is_invalid():
    reasons = validate_region(Region(0.5, 0.5, 0.5, 0.9))
    assert reasons, "x0 == x1 must be rejected"


def test_out_of_unit_square_is_invalid():
    assert validate_region(Region(1.2, 0.8, 1.5, 0.95))
    assert validate_region(Region(-0.1, 0.0, 0.5, 0.5))


def test_entirely_offscreen_region_is_invalid():
    # x0 >= 1.0 means the whole box is right of the screen.
    assert validate_region(Region(1.1, 0.1, 1.9, 0.9))


def test_non_finite_coordinates_are_invalid():
    assert validate_region(Region(float("nan"), 0.1, 0.9, 0.9))


def test_pixel_minimum_only_when_frame_size_known():
    # Without a frame size, only the structural checks run.
    assert validate_region(Region(0.0, 0.0, 0.01, 0.01)) == []
    # With a 100x100 frame the same box is 1x1 pixels, below the minimum.
    reasons = validate_region(Region(0.0, 0.0, 0.1, 0.1), frame_width=100, frame_height=100)
    assert any("smaller than" in reason for reason in reasons)


def test_region_to_pixels_maps_to_integer_box():
    assert region_to_pixels(Region(0.0, 0.0, 1.0, 1.0), 1280, 720) == (0, 0, 1280, 720)


def test_minimum_constants_match_design():
    assert MIN_REGION_WIDTH_PX == 64
    assert MIN_REGION_HEIGHT_PX == 24
