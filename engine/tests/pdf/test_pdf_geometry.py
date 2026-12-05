"""Upright geometry: CropBox, rotation and normalization."""

from __future__ import annotations

import pytest

from transly_engine.pdf import (
    normalize_rect,
    rotate_to_upright,
    upright_dimensions,
    upright_to_source,
)


def test_upright_dimensions_are_identity_for_no_rotation():
    assert upright_dimensions((0, 0, 612, 792), 0) == (612, 792)


def test_upright_dimensions_swap_for_quarter_turns():
    assert upright_dimensions((0, 0, 612, 792), 90) == (792, 612)
    assert upright_dimensions((0, 0, 612, 792), 270) == (792, 612)


def test_upright_dimensions_keep_axes_for_half_turn():
    assert upright_dimensions((0, 0, 612, 792), 180) == (612, 792)


def test_cropbox_offset_changes_dimensions():
    assert upright_dimensions((10, 20, 310, 420), 0) == (300, 400)


def test_normalize_rect_is_dpi_independent():
    # The same logical point normalized against two different render scales.
    assert normalize_rect(72, 72, 180, 120, 612, 792) == pytest.approx(
        (72 / 612, 72 / 792, 180 / 612, 120 / 792)
    )
    assert normalize_rect(144, 144, 360, 240, 1224, 1584) == pytest.approx(
        (144 / 1224, 144 / 1584, 360 / 1224, 240 / 1584)
    )


def test_rotate_to_upright_identity_maps_bottom_left_to_top_left():
    cropbox = (0, 0, 612, 792)
    # PDF point (72, 720) is near the top-left in upright space (y flipped).
    x, y = rotate_to_upright((72, 720), cropbox, 0)
    assert x == 72
    assert y == 792 - 720


def test_rotate_to_upright_quarter_turn_moves_corner():
    cropbox = (0, 0, 612, 792)
    # A 90° clockwise turn sends the crop's left edge to the top.
    x, y = rotate_to_upright((72, 720), cropbox, 90)
    assert x == 792 - 720
    assert y == 72


def test_round_trip_upright_to_source_is_inverse():
    cropbox = (0, 0, 612, 792)
    for rotation in (0, 90, 180, 270):
        point = (100.0, 200.0)
        upright = rotate_to_upright(point, cropbox, rotation)
        back = upright_to_source(upright, cropbox, rotation)
        assert back == pytest.approx((point[0] - 0, point[1] - 0), abs=1e-9)


def test_unsupported_rotation_is_rejected():
    with pytest.raises(ValueError):
        rotate_to_upright((0, 0), (0, 0, 612, 792), 45)
