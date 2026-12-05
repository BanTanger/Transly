"""Comic reading order.

``docs/design/15-data-model.md`` §2.5.6 fixes the manga order: panels first
(right-to-left), then within a panel bubbles are grouped into horizontal bands
read top-to-bottom and right-to-left inside a band, then within a bubble the
vertical text columns run right-to-left and lines inside a column run
top-to-bottom. The sorter writes dense 0-based ordinals and does not overwrite a
``user`` order source, so a manual reorder survives a re-run of OCR.
"""

from __future__ import annotations

from collections import defaultdict
from collections.abc import Sequence
from typing import TypeVar

from .types import Bbox, OcrBlock, ReadingDirection, WritingMode

__all__ = [
    "OrderedBlocks",
    "horizontal_bands",
    "order_comic_blocks",
    "vertical_columns",
]

T = TypeVar("T")


def _x0(block: OcrBlock) -> float:
    return block.bbox[0]


def _y0(block: OcrBlock) -> float:
    return block.bbox[1]


def _x1(block: OcrBlock) -> float:
    return block.bbox[2]


def _y1(block: OcrBlock) -> float:
    return block.bbox[3]


def _overlap(a0: float, a1: float, b0: float, b1: float) -> bool:
    return a0 < b1 and b0 < a1


def _band(items: Sequence[OcrBlock], axis: str) -> list[list[OcrBlock]]:
    """Greedy overlap bands along one axis.

    ``axis="y"`` returns horizontal bands top-to-bottom; ``axis="x"`` returns
    vertical columns left-to-right. Membership is stable in input order.
    """

    get_lo = _y0 if axis == "y" else _x0
    get_hi = _y1 if axis == "y" else _x1
    bands: list[list[OcrBlock]] = []
    lo: list[float] = []
    hi: list[float] = []
    for block in sorted(items, key=get_lo):
        placed = False
        for index, band in enumerate(bands):
            if _overlap(get_lo(block), get_hi(block), lo[index], hi[index]):
                band.append(block)
                hi[index] = max(hi[index], get_hi(block))
                placed = True
                break
        if not placed:
            bands.append([block])
            lo.append(get_lo(block))
            hi.append(get_hi(block))
    return bands


def horizontal_bands(blocks: Sequence[OcrBlock]) -> list[list[OcrBlock]]:
    """Horizontal bands, top-to-bottom."""

    return _band(blocks, "y")


def vertical_columns(blocks: Sequence[OcrBlock]) -> list[list[OcrBlock]]:
    """Vertical columns, left-to-right."""

    return _band(blocks, "x")


class OrderedBlocks:
    """The ordered blocks plus the sorter's confidence in that order."""

    __slots__ = ("blocks", "needs_review")

    def __init__(self, blocks: Sequence[OcrBlock], needs_review: bool) -> None:
        self.blocks: tuple[OcrBlock, ...] = tuple(blocks)
        self.needs_review = needs_review


def _reorder(ordered: Sequence[OcrBlock]) -> tuple[OcrBlock, ...]:
    """Re-emit blocks with dense 0-based ordinals, preserving user order."""

    return tuple(
        OcrBlock(
            source_text=block.source_text,
            polygon=block.polygon,
            bbox=block.bbox,
            writing_mode=block.writing_mode,
            confidence=block.confidence,
            locator=block.locator,
            ordinal=ordinal,
            order_source=block.order_source,
            container_path=block.container_path,
            page_index=block.page_index,
            source_start=block.source_start,
            source_end=block.source_end,
        )
        for ordinal, block in enumerate(ordered)
    )


def _panel(block: OcrBlock) -> int:
    path = block.container_path
    return path[1] if len(path) > 1 else 0


def _bubble(block: OcrBlock) -> int:
    path = block.container_path
    return path[2] if len(path) > 2 else 0


def _order_within_bubble(
    blocks: Sequence[OcrBlock],
    *,
    reading_direction: ReadingDirection,
) -> list[OcrBlock]:
    """Order lines inside one bubble: columns RTL for vertical, bands otherwise."""

    if blocks and all(block.writing_mode == "vertical_rl" for block in blocks):
        ordered: list[OcrBlock] = []
        for column in reversed(vertical_columns(blocks)):
            ordered.extend(sorted(column, key=_y0))
        return ordered
    ordered = []
    for band in horizontal_bands(blocks):
        ordered.extend(sorted(band, key=_x0, reverse=(reading_direction == "rtl")))
    return ordered


def order_comic_blocks(
    blocks: Sequence[OcrBlock],
    *,
    reading_direction: ReadingDirection = "rtl",
) -> OrderedBlocks:
    """Full comic order.

    ``order_source=user`` blocks keep their relative input position; they are
    never re-sorted, so a manual reorder is authoritative across re-OCR runs.
    """

    if not blocks:
        return OrderedBlocks((), False)

    user_blocks = [block for block in blocks if block.order_source == "user"]
    sortable = [block for block in blocks if block.order_source != "user"]

    panels: dict[int, list[OcrBlock]] = defaultdict(list)
    for block in sortable:
        panels[_panel(block)].append(block)

    ordered: list[OcrBlock] = []
    # Right-to-left panels: rightmost panel first.
    panel_order = sorted(
        panels, key=lambda p: min(_x0(b) for b in panels[p]), reverse=True
    )
    for panel in panel_order:
        bubbles: dict[int, list[OcrBlock]] = defaultdict(list)
        for block in panels[panel]:
            bubbles[_bubble(block)].append(block)
        # One representative block per bubble, then band the representatives.
        representatives = [
            min(lines, key=lambda b: (_y0(b), _x0(b)))
            for lines in bubbles.values()
        ]
        ordered_bubbles: list[OcrBlock] = []
        for band in horizontal_bands(representatives):
            ordered_bubbles.extend(
                sorted(band, key=_x0, reverse=(reading_direction == "rtl"))
            )
        for representative in ordered_bubbles:
            lines = bubbles[_bubble(representative)]
            ordered.extend(
                _order_within_bubble(lines, reading_direction=reading_direction)
            )

    # A user-ordered block keeps its manual position; user blocks sort first.
    final = list(user_blocks) + ordered
    return OrderedBlocks(_reorder(final), needs_review=False)
