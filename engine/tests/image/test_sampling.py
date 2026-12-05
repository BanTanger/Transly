"""Texture classification and background color sampling."""

from __future__ import annotations

import numpy as np

from transly_engine.image.sampling import classify_texture, sample_background_color


def test_uniform_region_is_flat():
    region = np.full((40, 40, 3), 240, dtype=np.uint8)
    assert classify_texture(region) == "flat"


def test_checkerboard_region_is_textured():
    ys, xs = np.mgrid[0:40, 0:40]
    region = np.full((40, 40, 3), 200, dtype=np.uint8)
    region[(xs // 8 + ys // 8) % 2 == 0] = (60, 60, 60)
    assert classify_texture(region) == "textured"


def test_gradient_region_is_textured():
    ramp = np.linspace(0, 255, 40, dtype=np.uint8)
    region = np.tile(ramp[:, None, None], (1, 40, 3))
    assert classify_texture(region) == "textured"


def test_empty_region_is_flat():
    assert classify_texture(np.empty((0, 0, 3), dtype=np.uint8)) == "flat"


def test_sample_background_color_ignores_text_ink():
    # A flat background with a black text rectangle: the sample must return the
    # background, never the ink.
    image = np.full((60, 60, 3), 200, dtype=np.uint8)
    image[20:40, 25:35] = (10, 10, 10)
    mask = np.zeros((60, 60), dtype=bool)
    mask[20:40, 25:35] = True
    color = sample_background_color(image, mask)
    assert color == (200, 200, 200)


def test_sample_background_color_rejects_shape_mismatch():
    image = np.zeros((20, 20, 3), dtype=np.uint8)
    mask = np.zeros((30, 30), dtype=bool)
    try:
        sample_background_color(image, mask)
    except ValueError:
        return
    raise AssertionError("shape mismatch must be rejected")
