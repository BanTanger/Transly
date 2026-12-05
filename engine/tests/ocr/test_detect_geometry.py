"""Detector postprocess: the mask is the page's scaled copy, so bbox is scale-invariant."""

from __future__ import annotations

import numpy as np
import pytest
from PIL import Image

from transly_engine.ocr.detect import (
    COMIC_INPUT_SIZE,
    _comic_postprocess,
    _comic_preprocess,
    _normalize_component,
)
from transly_engine.ocr.errors import InvalidGeometryError, OcrError
from transly_engine.ocr.geometry import bbox_of

# Page fractions of one text blob: top-left .. bottom-right.
INK = (0.40, 0.40, 0.50, 0.50)
LOWER_RIGHT = (0.82, 0.82, 0.94, 0.94)


def _mask_for(page_width: int, page_height: int, ink: tuple[float, ...]) -> np.ndarray:
    """The mask the model would emit for this page: the resized page at page ink.

    The ink rectangle is placed at the same *page* fractions on both pages, which
    is what the resized page actually contains; the mask size therefore follows
    ``_comic_preprocess`` rather than the page size.
    """

    tensor = _comic_preprocess(np, Image.new("RGB", (page_width, page_height)))
    _, _, mask_height, mask_width = tensor.shape
    mask = np.zeros((1, 1, mask_height, mask_width), dtype=np.float32)
    x0, y0, x1, y1 = (
        int(round(value * extent))
        for value, extent in zip(ink, (mask_width, mask_height, mask_width, mask_height))
    )
    mask[0, 0, y0:y1, x0:x1] = 1.0
    return mask


def _one_bbox(page_width: int, page_height: int, ink: tuple[float, ...]):
    regions = _comic_postprocess(np, [_mask_for(page_width, page_height, ink)])
    assert len(regions) == 1
    return bbox_of(regions[0].polygon)


def test_postprocess_bbox_is_the_page_ink_fraction():
    # A 600x800 page is upscaled to the model's short side, so normalizing the
    # mask with the page dimensions would report ~0.68 for ink at 0.40.
    assert _one_bbox(600, 800, INK) == pytest.approx(INK, abs=1e-3)


def test_postprocess_bbox_is_invariant_across_page_sizes():
    small = _one_bbox(600, 800, INK)
    large = _one_bbox(1125, 1635, INK)
    assert small == pytest.approx(large, abs=1e-3)


def test_sub_1024_page_lower_right_ink_is_not_out_of_range():
    # Before the mask-space fix this raised GeometryError: coordinate 1.4 is
    # outside [0, 1], which reached the worker as an unnamed failure.
    bbox = _one_bbox(600, 800, LOWER_RIGHT)
    assert bbox == pytest.approx(LOWER_RIGHT, abs=1e-3)
    assert all(0.0 <= value <= 1.0 for value in bbox)


def test_mask_shorter_than_model_input_still_normalizes_to_the_page():
    # Defensive: the fraction is the mask's own, so a mask that is not exactly
    # COMIC_INPUT_SIZE tall cannot produce a coordinate above 1.
    mask = np.zeros((1, 1, COMIC_INPUT_SIZE // 2, COMIC_INPUT_SIZE), dtype=np.float32)
    mask[0, 0, :, COMIC_INPUT_SIZE // 2 :] = 1.0
    regions = _comic_postprocess(np, [mask])
    assert bbox_of(regions[0].polygon) == pytest.approx((0.5, 0.0, 1.0, 1.0))


def test_invalid_component_is_a_classified_ocr_failure():
    # A mask polygon that leaves the unit square is a classified adapter
    # failure, never the geometry module's bare ValueError.
    with pytest.raises(InvalidGeometryError):
        _normalize_component(
            ((0.0, 0.0), (1200.0, 0.0), (1200.0, 10.0), (0.0, 10.0)),
            mask_width=COMIC_INPUT_SIZE,
            mask_height=COMIC_INPUT_SIZE,
        )
    assert issubclass(InvalidGeometryError, OcrError)
