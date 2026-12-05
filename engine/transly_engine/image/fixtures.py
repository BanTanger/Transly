"""Synthetic page seam for the image capability.

Real comic pages and LaMa weights are not redistributed, so the deterministic
repair/typeset/export pipeline runs over synthetic pages. The seam is enabled
only by the explicit ``--test-fixtures <dir>`` engine argument (the same argv
gate the OCR capability uses); a product engine never sees it. ``synthesize_page``
writes a real PNG to ``out_dir`` and returns the ``PageInput`` describing its
blocks, so the pipeline exercises the real mask, sampling, typeset and writer
code paths over a known page.

``numpy`` and ``pillow`` are imported lazily (like the rest of the image
capability), so configuring the gate never loads a numerical runtime.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from .types import ImageBlock, PageInput

__all__ = [
    "configure_test_fixtures",
    "synthesize_page",
    "synthetic_inpainter",
    "test_fixtures_dir",
]

_TEST_FIXTURES_DIR: Path | None = None

# A short translation that fits, a long one that overflows, and a vertical
# punctuation sample are fixed so the QA diagnostics are reproducible.
SHORT_TRANSLATION = "你好"
LONG_TRANSLATION = "这是很长很长很长很长很长很长的一段译文，用来验证溢出与长文诊断。"
VERTICAL_TRANSLATION = "你好、世界。「欢迎」！"


def _np():
    import numpy as np

    return np


def configure_test_fixtures(directory: Path | str | None) -> None:
    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    return _TEST_FIXTURES_DIR


def synthetic_inpainter(image: Any, mask: Any) -> Any:
    """Deterministic tile-level inpainter for the test seam.

    It fills the masked pixels of one tile with the tile's median background
    color, so the tile orchestration (overlap, locality, stitching) runs the
    same code as real LaMa without loading a weight. This is the test double for
    the real ``LamaInpainter``, exactly as the synthetic detector doubles the
    ONNX detector for OCR.
    """

    np = _np()
    result = image.copy()
    if not mask.any():
        return result
    unmasked = image[~mask]
    if unmasked.size == 0:
        fill = np.array([128, 128, 128], dtype=image.dtype)
    else:
        fill = np.median(unmasked.reshape(-1, image.shape[-1]), axis=0)
    result[mask] = fill.astype(image.dtype)
    return result


def _normalize(polygon: list[list[float]], width: int, height: int) -> tuple[tuple[float, float], ...]:
    return tuple((x / width, y / height) for x, y in polygon)


def _bbox_of(polygon: tuple[tuple[float, float], ...]) -> tuple[float, float, float, float]:
    xs = [point[0] for point in polygon]
    ys = [point[1] for point in polygon]
    return (min(xs), min(ys), max(xs), max(ys))


def _draw_text(image: Any, polygon: list[list[float]]) -> None:
    """Draw dark text ink inside one pixel-space polygon."""

    x0 = int(min(p[0] for p in polygon))
    x1 = int(max(p[0] for p in polygon))
    y0 = int(min(p[1] for p in polygon))
    y1 = int(max(p[1] for p in polygon))
    # A few horizontal ink strokes approximate glyphs inside the region.
    for offset in range(0, y1 - y0, 6):
        image[y0 + offset : y0 + offset + 2, x0 + 2 : x1 - 2] = (20, 20, 20)


def synthesize_page(
    kind: str,
    out_dir: Path | str,
    *,
    width: int = 400,
    height: int = 500,
) -> PageInput:
    """Write a solid or textured synthetic page and return its ``PageInput``.

    The page carries six blocks: one short erasable, one long (overflow) block,
    one vertical block with punctuation, one missing-glyph sample, and an
    untranslated + keyword-blocked pair whose original text must survive repair.
    """

    np = _np()
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    page = np.zeros((height, width, 3), dtype=np.uint8)
    if kind == "textured":
        # A two-tone checkerboard: high local variance and gradient response.
        ys, xs = np.mgrid[0:height, 0:width]
        page[...] = 200
        page[(xs // 16 + ys // 16) % 2 == 0] = (90, 90, 90)
    else:
        page[...] = 240

    short_poly = [[20, 20], [200, 20], [200, 60], [20, 60]]
    long_poly = [[20, 80], [380, 80], [380, 130], [20, 130]]
    vertical_poly = [[20, 150], [90, 150], [90, 320], [20, 320]]
    untranslated_poly = [[20, 340], [200, 340], [200, 380], [20, 380]]
    keyword_poly = [[20, 400], [200, 400], [200, 440], [20, 440]]
    missing_poly = [[20, 460], [200, 460], [200, 490], [20, 490]]

    for polygon in (short_poly, long_poly, vertical_poly, untranslated_poly, keyword_poly, missing_poly):
        _draw_text(page, polygon)

    image_path = out_dir / f"page-{kind}.png"
    from PIL import Image

    Image.fromarray(page).save(image_path, format="PNG")

    def block(
        locator: str,
        source: str,
        translation: str,
        polygon: list[list[float]],
        writing_mode: str,
        keyword_blocked: bool = False,
    ) -> ImageBlock:
        normalized = _normalize(polygon, width, height)
        return ImageBlock(
            locator=locator,
            source_text=source,
            translation=translation,
            polygon=normalized,
            bbox=_bbox_of(normalized),
            writing_mode=writing_mode,
            keyword_blocked=keyword_blocked,
        )

    blocks = (
        block("image:v1:block:0", "こんにちは", SHORT_TRANSLATION, short_poly, "horizontal_ltr"),
        block("image:v1:block:1", "とても長い原文です", LONG_TRANSLATION, long_poly, "horizontal_ltr"),
        block("image:v1:block:2", "縦書き", VERTICAL_TRANSLATION, vertical_poly, "vertical_rl"),
        block("image:v1:block:3", "未訳", "", untranslated_poly, "horizontal_ltr"),
        block("image:v1:block:4", "漫画", "漫画", keyword_poly, "horizontal_ltr", keyword_blocked=True),
        block("image:v1:block:5", "缺字", "你好𠮷", missing_poly, "horizontal_ltr"),
    )
    return PageInput(
        image_path=image_path,
        width=width,
        height=height,
        blocks=blocks,
    )
