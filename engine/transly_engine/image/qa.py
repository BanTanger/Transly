"""Locatable typeset diagnostics (QA).

A diagnostic names the block by its stable OCR locator and the specific defect,
so the document inspector can jump to the exact bubble. Nothing here crops,
shrinks below the readability floor, or disables a check to manufacture a pass:
an overflowing block is reported OVERFLOW, a character the font cannot render is
reported MISSING_GLYPH, a translation much longer than its source is LONG_TEXT,
and a vertical block containing punctuation is VERTICAL_PUNCTUATION.
"""

from __future__ import annotations

from .types import ImageBlock, QaIssue
from .typeset import Layout

__all__ = ["LONG_TEXT_RATIO", "collect_issues", "has_vertical_punctuation", "is_long_text"]

# A Chinese translation is typically 1.2-1.5x its Japanese source
# (research/04-image-pipeline.md §3); beyond that it is a long-text diagnostic.
LONG_TEXT_RATIO = 1.5

VERTICAL_PUNCTUATION = frozenset("、。「」『』（）．：；！？ー〜")


def is_long_text(block: ImageBlock) -> bool:
    source = len(block.source_text)
    if source == 0:
        return False
    return len(block.translation) / source > LONG_TEXT_RATIO


def has_vertical_punctuation(translation: str) -> bool:
    return any(char in VERTICAL_PUNCTUATION for char in translation)


def collect_issues(block: ImageBlock, layout: Layout) -> tuple[QaIssue, ...]:
    """Every defect for one block, keyed by locator."""

    issues: list[QaIssue] = []
    if layout.overflow:
        issues.append(
            QaIssue(
                block.locator,
                "OVERFLOW",
                "translation does not fit the region at the minimum font size",
            )
        )
    if layout.missing_glyphs:
        glyphs = "".join(layout.missing_glyphs)
        issues.append(
            QaIssue(
                block.locator,
                "MISSING_GLYPH",
                f"font lacks glyphs for {glyphs!r}",
            )
        )
    if is_long_text(block):
        issues.append(
            QaIssue(
                block.locator,
                "LONG_TEXT",
                "translation is much longer than the source and forces a small font",
            )
        )
    if block.writing_mode.startswith("vertical") and has_vertical_punctuation(
        block.translation
    ):
        issues.append(
            QaIssue(
                block.locator,
                "VERTICAL_PUNCTUATION",
                "vertical text contains punctuation that must be rotated/centered",
            )
        )
    return tuple(issues)
