"""CJK typesetting: horizontal/vertical layout, kinsoku, font fitting.

This is the part with no reusable library (research/04-image-pipeline.md §4.3):
horizontal and vertical CJK layout, the kinsoku (禁则) tables that keep a
closing bracket off a line start and an opening bracket off a line end, and
vertical punctuation handling. Font fitting shrinks from the region's natural
size down to a readability floor; below the floor the block is marked OVERFLOW,
never cropped, never silently shrunk, never "fixed" by disabling the check.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from .fonts import FontFamily

__all__ = [
    "KINSOKU_LINE_END",
    "KINSOKU_LINE_START",
    "Layout",
    "fit_and_layout",
    "layout_block",
    "wrap_horizontal",
    "wrap_vertical",
]

# 行尾禁则: opening brackets that must not end a line.
KINSOKU_LINE_END = frozenset("（〔［｛「『【《〈“‘〝([{")

# 行首禁则: closing punctuation and small kana that must not start a line.
KINSOKU_LINE_START = frozenset(
    "、。，．：；！？）〕］｝」』”’〟・ー〜ゝゞ々ぁぃぅぇぉゃゅょゎっゕゖ"
    "ァィゥェォャュョヮッヵヶー,.:;!?)]}>"
)

# A long translation that forces a font below this fraction of the region's
# natural size is a LONG_TEXT diagnostic, not a silent shrink.
READABLE_FONT_FRACTION = 0.6

Orientation = Literal["horizontal", "vertical"]


@dataclass(frozen=True, slots=True)
class Layout:
    """One fitted layout: line breaks, pixel extents and diagnostics."""

    font_size: int
    lines: tuple[str, ...]
    width: float
    height: float
    overflow: bool
    missing_glyphs: tuple[str, ...]

    @property
    def fits(self) -> bool:
        return not self.overflow


def _text_width(text: str, font: FontFamily, size: int) -> float:
    return sum(font.glyph_advance(char, size) for char in text)


def wrap_horizontal(
    text: str,
    font: FontFamily,
    size: int,
    max_width: float,
) -> tuple[str, ...]:
    """Greedy char wrap with kinsoku: no line starts/ends on forbidden chars."""

    if not text:
        return ("",)
    lines: list[str] = []
    current = ""
    current_width = 0.0
    for char in text:
        advance = font.glyph_advance(char, size)
        if current and current_width + advance > max_width:
            lines.append(current)
            current = ""
            current_width = 0.0
        current += char
        current_width += advance
    if current:
        lines.append(current)
    return _apply_horizontal_kinsoku(lines, font, size)


def _apply_horizontal_kinsoku(
    lines: list[str],
    font: FontFamily,
    size: int,
) -> tuple[str, ...]:
    """Push a line-end opening bracket down; pull a line-start closer up."""

    result = [line for line in lines if line]
    changed = True
    while changed:
        changed = False
        for index in range(len(result) - 1):
            line = result[index]
            following = result[index + 1]
            if line and line[-1] in KINSOKU_LINE_END:
                moved = line[-1]
                result[index] = line[:-1]
                result[index + 1] = moved + following
                changed = True
                break
            if following and following[0] in KINSOKU_LINE_START and line:
                moved = line[-1]
                result[index] = line[:-1]
                result[index + 1] = moved + following
                changed = True
                break
        result = [line for line in result if line]
    return tuple(result)


def wrap_vertical(
    text: str,
    font: FontFamily,
    size: int,
    max_height: float,
) -> tuple[str, ...]:
    """Vertical columns: top-to-bottom within a column, right-to-left across."""

    if not text:
        return ("",)
    line_height = font.line_height(size)
    per_column = max(1, int(max_height / line_height))
    columns = [
        text[start : start + per_column]
        for start in range(0, len(text), per_column)
    ]
    return _apply_vertical_kinsoku(columns)


def _apply_vertical_kinsoku(columns: list[str]) -> tuple[str, ...]:
    """A column must not start with a closer nor end with an opener."""

    result = [column for column in columns if column]
    changed = True
    while changed:
        changed = False
        for index in range(len(result) - 1):
            column = result[index]
            following = result[index + 1]
            if column and column[-1] in KINSOKU_LINE_END and following:
                moved = column[-1]
                result[index] = column[:-1]
                result[index + 1] = moved + following
                changed = True
                break
            if following and following[0] in KINSOKU_LINE_START and column:
                moved = column[-1]
                result[index] = column[:-1]
                result[index + 1] = moved + following
                changed = True
                break
        result = [column for column in result if column]
    return tuple(result)


def _orientation(writing_mode: str) -> Orientation:
    return "vertical" if writing_mode.startswith("vertical") else "horizontal"


def _layout_at(
    text: str,
    font: FontFamily,
    size: int,
    orientation: Orientation,
    max_width: float,
    max_height: float,
) -> Layout:
    missing = tuple(dict.fromkeys(char for char in text if not font.has_glyph(char)))
    if orientation == "vertical":
        columns = wrap_vertical(text, font, size, max_height)
        column_width = float(size)
        width = len(columns) * column_width
        height = min(
            max_height,
            (max(len(column) for column in columns) if columns else 0)
            * font.line_height(size),
        )
        overflow = width > max_width or (
            columns
            and any(
                len(column) * font.line_height(size) > max_height for column in columns
            )
        )
        return Layout(size, columns, width, height, overflow, missing)
    lines = wrap_horizontal(text, font, size, max_width)
    width = max((_text_width(line, font, size) for line in lines), default=0.0)
    height = len(lines) * font.line_height(size)
    overflow = width > max_width or height > max_height
    return Layout(size, lines, width, height, overflow, missing)


def layout_block(
    block: "object",
    font: FontFamily,
    *,
    region_width: float,
    region_height: float,
    min_font_size: int,
    max_font_size: int,
) -> Layout:
    """Fit and lay out one block's translation into a pixel region."""

    text = block.translation
    orientation = _orientation(block.writing_mode)
    if max_font_size < min_font_size:
        max_font_size = min_font_size
    best: Layout | None = None
    low, high = min_font_size, max_font_size
    while low <= high:
        mid = (low + high) // 2
        candidate = _layout_at(
            text, font, mid, orientation, region_width, region_height
        )
        if candidate.fits:
            best = candidate
            low = mid + 1
        else:
            high = mid - 1
    if best is not None:
        return best
    layout = _layout_at(
        text, font, min_font_size, orientation, region_width, region_height
    )
    return Layout(
        layout.font_size,
        layout.lines,
        layout.width,
        layout.height,
        True,
        layout.missing_glyphs,
    )


def fit_and_layout(
    block: "object",
    font: FontFamily,
    *,
    region_width: float,
    region_height: float,
) -> Layout:
    """Convenience wrapper: natural max font, readability floor as the minimum.

    The natural font is bounded by the dimension that constrains its layout: the
    line height for horizontal text, and the column width for vertical text.
    """

    vertical = block.writing_mode.startswith("vertical")
    if vertical:
        max_font_size = max(4, int(min(region_width, region_height / 1.2)))
    else:
        max_font_size = max(4, int(region_height / 1.2))
    min_font_size = max(4, int(max_font_size * READABLE_FONT_FRACTION))
    return layout_block(
        block,
        font,
        region_width=region_width,
        region_height=region_height,
        min_font_size=min_font_size,
        max_font_size=max_font_size,
    )
