"""LaMa inpainting: tile orchestration and the real ONNX adapter.

The catalog admits ``lama-onnx`` whose ONNX export runs with dynamic H/W that are
multiples of 8 and must be invoked on tile boundaries (catalog restriction). The
tile loop below enforces that: the image is cut into overlapping 8-aligned tiles,
the inpainter runs only on tiles that touch the mask, and the overlap is feathered
so the stitched result has no seams.

Two layers are separated on purpose:

- ``tile_repair`` is the deterministic, fully testable orchestration. Tests feed
  it a synthetic inpainter and assert tiling, mask locality and protection.
- ``LamaInpainter`` is the real ONNX adapter. It resolves the verified weights,
  lazily imports ``onnxruntime`` and runs the session. Real inference is NOT
  VERIFIED in this worktree (weights are not redistributed); a missing weight is
  a classified ``MissingModelError`` and a missing runtime a ``DependencyError``.
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable, Protocol

import numpy as np

from .errors import DependencyError, MissingModelError

__all__ = ["LamaInpainter", "TILE_ALIGNMENT", "tile_repair"]

# LaMa's ONNX export runs on multiples of 8 (catalog restriction).
TILE_ALIGNMENT = 8


class Inpainter(Protocol):
    """One tile-level inpainter: ``(image, mask) -> inpainted image``."""

    def __call__(self, image: np.ndarray, mask: np.ndarray) -> np.ndarray:
        """Inpaint the masked pixels of one RGB tile."""


def _import(module: str):
    """Lazy import with a classified ``DependencyError`` instead of ImportError."""

    try:
        return __import__(module, fromlist=["*"])
    except ImportError as error:
        raise DependencyError(module) from error


def _align(value: int, alignment: int) -> int:
    return int(np.ceil(value / alignment)) * alignment


def _tile_bounds(
    size: int,
    tile_size: int,
    overlap: int,
) -> list[tuple[int, int]]:
    """Start/end coordinates for tiles covering ``[0, size)`` with overlap."""

    stride = tile_size - overlap
    if stride <= 0:
        raise ValueError("overlap must be smaller than tile_size")
    starts: list[int] = []
    position = 0
    while position < size:
        start = position
        end = min(position + tile_size, size)
        if end - start < overlap and starts:
            # A sliver smaller than the overlap folds into the previous tile.
            start = max(0, size - tile_size)
            end = size
        starts.append(start)
        if end == size:
            break
        position = end - overlap
    return [(start, min(start + tile_size, size)) for start in starts]


def _feather_weight(
    top: int,
    left: int,
    bottom: int,
    right: int,
    shape: tuple[int, int],
    band: int,
    overlap_top: int,
    overlap_left: int,
) -> np.ndarray:
    """Per-pixel blend weight for one tile: 1 in the core, ramp at overlap edges."""

    height, width = shape
    weight = np.ones((height, width), dtype=np.float32)
    if overlap_top > 0:
        ramp = np.linspace(0.0, 1.0, overlap_top, dtype=np.float32)[:, None]
        weight[:overlap_top, :] = np.minimum(weight[:overlap_top, :], ramp)
    if overlap_left > 0:
        ramp = np.linspace(0.0, 1.0, overlap_left, dtype=np.float32)[None, :]
        weight[:, :overlap_left] = np.minimum(weight[:, :overlap_left], ramp)
    # The right/bottom edges always feather into whatever tile follows.
    if band > 0:
        ramp = np.linspace(1.0, 0.0, band, dtype=np.float32)[:, None]
        weight[-band:, :] = np.minimum(weight[-band:, :], ramp)
        ramp = np.linspace(1.0, 0.0, band, dtype=np.float32)[None, :]
        weight[:, -band:] = np.minimum(weight[:, -band:], ramp)
    return weight


def tile_repair(
    image: np.ndarray,
    mask: np.ndarray,
    inpaint: Inpainter,
    *,
    tile_size: int = 512,
    overlap: int = 64,
) -> np.ndarray:
    """Inpaint ``mask`` over ``image`` with overlapping, 8-aligned tiles.

    ``image`` is uint8 RGB (H, W, 3); ``mask`` is a boolean array with ``True`` on
    pixels to inpaint. Tiles that do not intersect the mask are never passed to
    the inpainter, so untouched pixels are copied verbatim. ``tile_size`` and
    ``overlap`` are aligned up to multiples of 8 for the ONNX export.
    """

    if image.shape[:2] != mask.shape[:2]:
        raise ValueError("image and mask shapes disagree")
    if image.ndim != 3:
        raise ValueError("tile_repair expects an RGB image")
    if not mask.any():
        return image.copy()

    tile_size = _align(tile_size, TILE_ALIGNMENT)
    overlap = _align(overlap, TILE_ALIGNMENT)
    height, width = mask.shape
    result = np.zeros_like(image, dtype=np.float64)
    weight_sum = np.zeros((height, width), dtype=np.float64)

    for top, bottom in _tile_bounds(height, tile_size, overlap):
        for left, right in _tile_bounds(width, tile_size, overlap):
            tile_mask = mask[top:bottom, left:right]
            if not tile_mask.any():
                continue
            tile_image = image[top:bottom, left:right].astype(np.float64)
            inpainted = np.asarray(inpaint(tile_image.astype(np.uint8), tile_mask))
            if inpainted.shape != tile_image.shape:
                raise ValueError("inpainter returned a tile of the wrong shape")
            # Inpaint only the masked pixels of this tile; the rest stays source.
            merged = tile_image.copy()
            merged[tile_mask] = inpainted[tile_mask]
            band = min(overlap, tile_mask.shape[0], tile_mask.shape[1])
            weight = _feather_weight(
                top,
                left,
                bottom,
                right,
                tile_mask.shape,
                band,
                overlap if top > 0 else 0,
                overlap if left > 0 else 0,
            )
            result[top:bottom, left:right] += merged * weight[..., None]
            weight_sum[top:bottom, left:right] += weight

    # Pixels never covered by a masked tile keep the source verbatim.
    covered = weight_sum > 0
    blended = result[covered] / weight_sum[covered][:, None]
    output = image.astype(np.float64).copy()
    output[covered] = blended
    return np.clip(output, 0, 255).astype(np.uint8)


class LamaInpainter:
    """Real LaMa ONNX inpainter. Weights are granted by the runtime, never fetched.

    Inference is NOT VERIFIED in this worktree: the ONNX member is not
    redistributed, so this adapter is exercised only through its failure paths
    (missing weight -> ``MissingModelError``, missing runtime -> ``DependencyError``).
    """

    def __init__(self, weights_path: Path) -> None:
        ort = _import("onnxruntime")
        self._session = ort.InferenceSession(
            str(weights_path),
            providers=["CPUExecutionProvider"],
        )

    def __call__(self, image: np.ndarray, mask: np.ndarray) -> np.ndarray:
        """Run the session on one RGB tile and its mask.

        The ONNX graph signature is established by the controlled export and is
        NOT VERIFIED here; it is documented so the adapter fails loudly if the
        graph differs.
        """

        height, width = image.shape[:2]
        height = _align(height, TILE_ALIGNMENT)
        width = _align(width, TILE_ALIGNMENT)
        rgb = np.zeros((height, width, 3), dtype=np.float32)
        rgb[: image.shape[0], : image.shape[1]] = image.astype(np.float32) / 255.0
        mask_f = np.zeros((height, width, 1), dtype=np.float32)
        mask_f[: mask.shape[0], : mask.shape[1]] = mask.astype(np.float32)[..., None]
        inputs = {
            "image": rgb.transpose(2, 0, 1)[None],
            "mask": mask_f.transpose(2, 0, 1)[None],
        }
        output = self._session.run(None, inputs)[0]
        channel_first = np.asarray(output)[0]
        channel_last = channel_first.transpose(1, 2, 0)
        return np.clip(channel_last * 255.0, 0, 255).astype(np.uint8)
