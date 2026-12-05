"""Low-texture judgment and background color sampling.

A comic bubble on a flat fill can be erased by repainting the text region with
its local background color (zero model, no artifact). A gradient, screentone,
hatching or speed-line background breaks that: a single sampled color would cut
the texture. The judgment is the local dispersion of the region around the text:
luminance variance plus a gradient (edge) response. Below both thresholds the
region is ``flat``; otherwise it is ``textured`` and must go through LaMa.
"""

from __future__ import annotations

from typing import Literal

import numpy as np

__all__ = [
    "TextureClass",
    "classify_texture",
    "sample_background_color",
]

TextureClass = Literal["flat", "textured"]

# Default thresholds, calibrated on the synthetic fixtures and documented as a
# real-machine calibration candidate (research/04-image-pipeline.md §9.1).
DEFAULT_VARIANCE_THRESHOLD = 0.004
DEFAULT_GRADIENT_THRESHOLD = 0.05


def _luminance(region: np.ndarray) -> np.ndarray:
    """Perceptual luminance of an RGB uint8 array (0..1)."""

    if region.ndim == 2:
        return region.astype(np.float64) / 255.0
    r, g, b = region[..., 0], region[..., 1], region[..., 2]
    return (0.2126 * r + 0.7152 * g + 0.0722 * b).astype(np.float64) / 255.0


def _gradient_magnitude(luminance: np.ndarray) -> float:
    """Mean absolute first-difference as a cheap edge response (0..1)."""

    if luminance.size < 2:
        return 0.0
    dy = np.abs(np.diff(luminance, axis=0))
    dx = np.abs(np.diff(luminance, axis=1))
    return float((dy.mean() + dx.mean()) / 2.0)


def classify_texture(
    region: np.ndarray,
    *,
    variance_threshold: float = DEFAULT_VARIANCE_THRESHOLD,
    gradient_threshold: float = DEFAULT_GRADIENT_THRESHOLD,
) -> TextureClass:
    """Classify the background around one text region.

    ``region`` is the uint8 RGB (or grayscale) crop around the text, ideally with
    the text pixels already excluded so the text ink does not itself count as
    texture. The caller passes the masked background; a caller that passes the
    raw crop would over-classify, so the mask step is the caller's contract.
    """

    if region.size == 0:
        return "flat"
    luminance = _luminance(region)
    variance = float(luminance.var())
    gradient = _gradient_magnitude(luminance)
    if variance < variance_threshold and gradient < gradient_threshold:
        return "flat"
    return "textured"


def sample_background_color(
    image: np.ndarray,
    mask: np.ndarray,
) -> tuple[int, int, int]:
    """Median background color just outside the text mask.

    ``mask`` is a boolean array with ``True`` on text pixels. The background is
    the thin ring of pixels that touch the mask, so the sample reflects the local
    fill the text sits on. The median is robust to a stray ink or anti-aliasing
    pixel; it never samples the text itself.
    """

    if image.shape[:2] != mask.shape[:2]:
        raise ValueError("image and mask shapes disagree")
    neighbor = _dilate(mask)
    ring = neighbor & ~mask
    background = image[ring]
    if background.size == 0:
        # No ring (mask covers the whole crop); fall back to the full image.
        background = image.reshape(-1, image.shape[-1])
    median = np.median(background, axis=0)
    values = tuple(int(round(float(value))) for value in median)
    if len(values) == 1:
        value = values[0]
        return (value, value, value)
    return (values[0], values[1], values[2])


def _dilate(mask: np.ndarray) -> np.ndarray:
    """One-pixel 4-neighbour dilation of a boolean mask."""

    if mask.ndim != 2:
        raise ValueError("mask must be 2D")
    padded = np.pad(mask, 1, mode="constant", constant_values=False)
    up = padded[:-2, 1:-1]
    down = padded[2:, 1:-1]
    left = padded[1:-1, :-2]
    right = padded[1:-1, 2:]
    return mask | up | down | left | right
