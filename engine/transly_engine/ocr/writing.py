"""Writing-mode detection for OCR regions.

Japanese manga defaults to vertical right-to-left text; a region that is wider
than tall is horizontal. The detection is geometry-only and deterministic, so it
is reproducible across re-runs without a model.
"""

from __future__ import annotations

from .types import Bbox, WritingMode

__all__ = ["classify_writing_mode", "default_writing_mode"]

# Vertical text is set when the region is at least this much taller than wide.
VERTICAL_ASPECT = 1.4

# Languages whose native layout is vertical (CJK).
_VERTICAL_LANGUAGES = frozenset({"ja", "zh", "zh-Hans", "zh-Hant", "ko"})


def default_writing_mode(source_lang: str | None) -> WritingMode:
    """The default mode for a language when no per-region shape is known."""

    if source_lang in _VERTICAL_LANGUAGES:
        return "vertical_rl"
    return "horizontal_ltr"


def classify_writing_mode(
    bbox: Bbox,
    *,
    source_lang: str | None,
) -> WritingMode:
    """Classify one region by its aspect ratio and the source language.

    A CJK region taller than wide is ``vertical_rl``; a wide CJK region and every
    non-CJK region are ``horizontal_ltr``. The rtl/lr distinction for horizontal
    text is not an OCR concern: manga horizontal text is still read right-to-left
    at the page level, which the ordering layer owns.
    """

    x0, y0, x1, y1 = bbox
    width = x1 - x0
    height = y1 - y0
    if width <= 0.0 or height <= 0.0:
        raise ValueError("bbox must have positive width and height")
    if source_lang in _VERTICAL_LANGUAGES and height / width >= VERTICAL_ASPECT:
        return "vertical_rl"
    return "horizontal_ltr"
