"""Text masks and mask protection.

The erase mask is the union of the text regions to remove, dilated a little so
the anti-aliased ink edge is covered. Protection is decided per block before the
mask is built: an untranslated block or a keyword-blocked block never contributes
pixels to the mask, so its original glyphs survive repair unchanged. Protection
is structural (the mask simply omits the region), not a post-hoc overwrite.
"""

from __future__ import annotations

import numpy as np

from .types import ImageBlock, PageInput

__all__ = ["block_mask", "build_text_mask", "protected_locators"]

DILATE_PIXELS = 2


def protected_locators(page: PageInput) -> frozenset[str]:
    """Locators whose original text must not be erased."""

    return frozenset(block.locator for block in page.blocks if block.protected)


def block_mask(
    page: PageInput,
    block: ImageBlock,
    *,
    dilate_px: int = DILATE_PIXELS,
) -> np.ndarray:
    """Boolean mask for one block's polygon, in page pixel coordinates."""

    mask = np.zeros((page.height, page.width), dtype=bool)
    _fill_polygon(mask, block.polygon, page.width, page.height)
    if dilate_px > 0:
        mask = _dilate(mask, dilate_px)
    return mask


def build_text_mask(
    page: PageInput,
    *,
    dilate_px: int = DILATE_PIXELS,
) -> np.ndarray:
    """The union of erasable text regions; protected blocks are excluded."""

    mask = np.zeros((page.height, page.width), dtype=bool)
    for block in page.blocks:
        if block.protected:
            continue
        _fill_polygon(mask, block.polygon, page.width, page.height)
    if dilate_px > 0:
        mask = _dilate(mask, dilate_px)
    return mask


def _fill_polygon(
    mask: np.ndarray,
    polygon: tuple[tuple[float, float], ...],
    width: int,
    height: int,
) -> None:
    """Fill one normalized polygon into a pixel-space boolean mask.

    Ray casting against the pixel-centre grid gives an even-odd fill that agrees
    between a normalized polygon and a differently scaled page. The polygon is
    the OCR detector's clockwise region; winding is irrelevant to the even-odd
    test.
    """

    if not polygon:
        return
    vertices = np.array(
        [(point[0] * width, point[1] * height) for point in polygon],
        dtype=np.float64,
    )
    x0 = int(np.floor(vertices[:, 0].min()))
    x1 = int(np.ceil(vertices[:, 0].max())) + 1
    y0 = int(np.floor(vertices[:, 1].min()))
    y1 = int(np.ceil(vertices[:, 1].max())) + 1
    x0 = max(0, x0)
    y0 = max(0, y0)
    x1 = min(width, x1)
    y1 = min(height, y1)
    if x1 <= x0 or y1 <= y0:
        return
    grid_x, grid_y = np.meshgrid(
        np.arange(x0, x1) + 0.5, np.arange(y0, y1) + 0.5
    )
    inside = np.zeros_like(grid_x, dtype=bool)
    count = len(vertices)
    for index in range(count):
        xa, ya = vertices[index]
        xb, yb = vertices[(index + 1) % count]
        straddle = (ya > grid_y) != (yb > grid_y)
        if not straddle.any():
            continue
        cross_x = xa + (grid_y - ya) * (xb - xa) / (yb - ya)
        inside ^= straddle & (grid_x < cross_x)
    mask[y0:y1, x0:x1] |= inside


def _dilate(mask: np.ndarray, iterations: int) -> np.ndarray:
    """Iterated 4-neighbour dilation of a boolean mask."""

    for _ in range(iterations):
        padded = np.pad(mask, 1, mode="constant", constant_values=False)
        mask = (
            mask
            | padded[:-2, 1:-1]
            | padded[2:, 1:-1]
            | padded[1:-1, :-2]
            | padded[1:-1, 2:]
        )
    return mask
