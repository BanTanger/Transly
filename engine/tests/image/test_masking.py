"""Mask building and protection."""

from __future__ import annotations

from pathlib import Path

import numpy as np

from transly_engine.image.masking import (
    block_mask,
    build_text_mask,
    protected_locators,
)
from transly_engine.image.types import ImageBlock, PageInput


def _block(locator, translation, polygon, writing_mode="horizontal_ltr", blocked=False):
    xs = [p[0] for p in polygon]
    ys = [p[1] for p in polygon]
    return ImageBlock(
        locator=locator,
        source_text="src",
        translation=translation,
        polygon=tuple(polygon),
        bbox=(min(xs), min(ys), max(xs), max(ys)),
        writing_mode=writing_mode,
        keyword_blocked=blocked,
    )


def _page(blocks):
    return PageInput(
        image_path=Path("/tmp/page.png"),
        width=100,
        height=100,
        blocks=tuple(blocks),
    )


def test_protected_locators_cover_untranslated_and_keyword():
    blocks = (
        _block("a", "译文", ((0.1, 0.1), (0.3, 0.1), (0.3, 0.3), (0.1, 0.3))),
        _block("b", "", ((0.5, 0.1), (0.7, 0.1), (0.7, 0.3), (0.5, 0.3))),
        _block("c", "译文", ((0.1, 0.5), (0.3, 0.5), (0.3, 0.7), (0.1, 0.7)), blocked=True),
    )
    assert protected_locators(_page(blocks)) == frozenset({"b", "c"})


def test_build_text_mask_excludes_protected_blocks():
    blocks = (
        _block("a", "译文", ((0.1, 0.1), (0.3, 0.1), (0.3, 0.3), (0.1, 0.3))),
        _block("b", "", ((0.5, 0.1), (0.7, 0.1), (0.7, 0.3), (0.5, 0.3))),
    )
    mask = build_text_mask(_page(blocks))
    assert mask[15, 20]  # inside block a (10..30)
    assert not mask[15, 60]  # inside block b (50..70) must stay clean


def test_block_mask_fills_polygon_interior():
    block = _block("a", "译文", ((0.1, 0.1), (0.3, 0.1), (0.3, 0.3), (0.1, 0.3)))
    mask = block_mask(_page((block,)), block)
    assert bool(mask[20, 20])
    assert not bool(mask[80, 80])
