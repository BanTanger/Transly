"""Comic reading order.

``docs/design/15-data-model.md`` §2.5.6 fixes the manga order: panels are banded
into horizontal rows top-to-bottom and read right-to-left inside a row, bubbles
repeat the same row rule inside a panel, and vertical text columns run
right-to-left with lines top-to-bottom inside a column. The sorter writes dense
0-based ordinals. A block the user already ordered (``order_source="user"``)
keeps its position, so a manual reorder survives a re-run of OCR. When geometry
is ambiguous (overlapping blocks) the sorter sets ``needs_review`` instead of
guessing.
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

# Two blocks whose bounding boxes overlap by more than this fraction of the
# smaller block are ambiguous: the sorter cannot pick a confident order.
_OVERLAP_REVIEW_THRESHOLD = 0.05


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


def _vertical_order(blocks: Sequence[OcrBlock]) -> list[OcrBlock]:
    """Vertical text: columns right-to-left, lines top-to-bottom inside each."""

    ordered: list[OcrBlock] = []
    for column in reversed(vertical_columns(blocks)):
        ordered.extend(sorted(column, key=_y0))
    return ordered


def _horizontal_order(
    blocks: Sequence[OcrBlock], *, reading_direction: ReadingDirection
) -> list[OcrBlock]:
    """Horizontal text: bands top-to-bottom, right-to-left (or left-to-right)."""

    ordered: list[OcrBlock] = []
    for band in horizontal_bands(blocks):
        ordered.extend(sorted(band, key=_x0, reverse=(reading_direction == "rtl")))
    return ordered


def _order_within_bubble(
    blocks: Sequence[OcrBlock],
    *,
    reading_direction: ReadingDirection,
) -> list[OcrBlock]:
    """Order lines inside one bubble.

    Vertical columns stay contiguous as one right-to-left group; horizontal
    lines are banded separately, so a mixed-orientation bubble never interleaves
    a column with a horizontal line.
    """

    vertical = [block for block in blocks if block.writing_mode.startswith("vertical")]
    horizontal = [block for block in blocks if not block.writing_mode.startswith("vertical")]
    if not horizontal:
        return _vertical_order(vertical)
    if not vertical:
        return _horizontal_order(horizontal, reading_direction=reading_direction)
    return _vertical_order(vertical) + _horizontal_order(
        horizontal, reading_direction=reading_direction
    )


def _banded_ranges(
    boxes: dict[int, tuple[float, float, float, float]],
    ids: list[int],
) -> list[list[int]]:
    """Group panel/bubble ids into top-to-bottom horizontal bands by y-overlap."""

    order = sorted(ids, key=lambda identity: boxes[identity][1])
    bands: list[list[int]] = []
    lo: list[float] = []
    hi: list[float] = []
    for identity in order:
        x0, y0, x1, y1 = boxes[identity]
        placed = False
        for index, band in enumerate(bands):
            if _overlap(y0, y1, lo[index], hi[index]):
                band.append(identity)
                hi[index] = max(hi[index], y1)
                placed = True
                break
        if not placed:
            bands.append([identity])
            lo.append(y0)
            hi.append(y1)
    return bands


def _container_boxes(
    grouped: dict[int, list[OcrBlock]],
) -> dict[int, tuple[float, float, float, float]]:
    """One bounding box per container id, from its blocks."""

    return {
        identity: (
            min(_x0(block) for block in blocks),
            min(_y0(block) for block in blocks),
            max(_x1(block) for block in blocks),
            max(_y1(block) for block in blocks),
        )
        for identity, blocks in grouped.items()
    }


def _order_containers(
    grouped: dict[int, list[OcrBlock]], *, reading_direction: ReadingDirection
) -> list[int]:
    """Band container ids top-to-bottom, then right-to-left within a band."""

    boxes = _container_boxes(grouped)
    ordered: list[int] = []
    for band in _banded_ranges(boxes, list(grouped)):
        ordered.extend(
            sorted(band, key=lambda identity: boxes[identity][0], reverse=(reading_direction == "rtl"))
        )
    return ordered


def _sort_sortable(
    blocks: Sequence[OcrBlock], *, reading_direction: ReadingDirection
) -> list[OcrBlock]:
    """Geometrically order the non-user blocks: panels, then bubbles, then lines."""

    if not blocks:
        return []
    panels: dict[int, list[OcrBlock]] = defaultdict(list)
    for block in blocks:
        panels[_panel(block)].append(block)

    ordered: list[OcrBlock] = []
    for panel in _order_containers(panels, reading_direction=reading_direction):
        bubbles: dict[int, list[OcrBlock]] = defaultdict(list)
        for block in panels[panel]:
            bubbles[_bubble(block)].append(block)
        for bubble in _order_containers(bubbles, reading_direction=reading_direction):
            ordered.extend(
                _order_within_bubble(
                    bubbles[bubble], reading_direction=reading_direction
                )
            )
    return ordered


def _ambiguous(blocks: Sequence[OcrBlock]) -> bool:
    """True when two blocks overlap enough to make their order ambiguous."""

    for index, left in enumerate(blocks):
        x0, y0, x1, y1 = left.bbox
        left_area = max((x1 - x0) * (y1 - y0), 0.0)
        for right in blocks[index + 1 :]:
            rx0, ry0, rx1, ry1 = right.bbox
            ix0 = max(x0, rx0)
            iy0 = max(y0, ry0)
            ix1 = min(x1, rx1)
            iy1 = min(y1, ry1)
            if ix1 <= ix0 or iy1 <= iy0:
                continue
            intersection = (ix1 - ix0) * (iy1 - iy0)
            right_area = max((rx1 - rx0) * (ry1 - ry0), 0.0)
            smaller = min(left_area, right_area)
            if smaller > 0.0 and intersection / smaller > _OVERLAP_REVIEW_THRESHOLD:
                return True
    return False


def order_comic_blocks(
    blocks: Sequence[OcrBlock],
    *,
    reading_direction: ReadingDirection = "rtl",
) -> OrderedBlocks:
    """Full comic order.

    ``order_source="user"`` blocks keep their exact input position (a stable
    merge), so a manual reorder is authoritative across re-OCR runs; the
    remaining blocks fill the open positions in geometric order.
    """

    if not blocks:
        return OrderedBlocks((), False)

    sortable = _sort_sortable(
        [block for block in blocks if block.order_source != "user"],
        reading_direction=reading_direction,
    )

    # Stable merge: user blocks stay where the user put them; auto blocks fill
    # the gaps in their sorted order.
    result: list[OcrBlock] = []
    iterator = iter(sortable)
    for block in blocks:
        if block.order_source == "user":
            result.append(block)
        else:
            result.append(next(iterator))

    return OrderedBlocks(_reorder(result), needs_review=_ambiguous(blocks))
