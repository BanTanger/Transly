"""Closed OCR domain types.

Every coordinate here is normalized to the upright page: origin at the top-left,
``0 <= x <= 1`` and ``0 <= y <= 1`` (see ``docs/design/15-data-model.md`` §2.5).
``bbox`` is the axis-aligned bounding box of ``polygon``. ``polygon`` is
clockwise with at least three non-collinear points. No value is rounded to a
pixel, so a display scale change never alters the stored geometry.

The shapes mirror the frozen core contracts ``BBox``, ``Polygon``, ``Point``,
``WritingMode`` and ``OrderSource``; nothing here invents a wire value.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Literal

# Normalized point and box. ``Bbox`` is ``(x0, y0, x1, y1)``.
Point = tuple[float, float]
Polygon = tuple[Point, ...]
Bbox = tuple[float, float, float, float]

WritingMode = Literal[
    "horizontal_ltr", "horizontal_rtl", "vertical_rl", "vertical_lr"
]
ReadingDirection = Literal["ltr", "rtl"]
OrderSource = Literal["extractor", "rtl_sort", "user"]

# container_path is an integer path, matching the frozen ContainerPath contract
# (at most 16 levels). Comic pages use ``[page, panel, bubble, line]``.
ContainerPath = tuple[int, ...]

# Warning codes are the frozen WarningCode enum. OCR emits the two OCR-specific
# members; the rest are other tickets' vocabulary.
OCR_LOW_CONFIDENCE = "OCR_LOW_CONFIDENCE"
ASSET_MISSING = "ASSET_MISSING"


@dataclass(frozen=True, slots=True)
class OcrWarning:
    """One non-fatal OCR observation, mapped to a frozen WarningCode."""

    code: str
    message: str


@dataclass(frozen=True, slots=True)
class DetectedRegion:
    """One detector output before recognition.

    ``polygon`` is normalized. ``panel`` and ``bubble`` are zero-based layout
    indices from the detector's layout pass; they seed the container path and the
    stable locator, and are not the final reading order.
    """

    polygon: Polygon
    confidence: float
    panel: int = 0
    bubble: int = 0
    line: int = 0

    def __post_init__(self) -> None:
        if not 0.0 <= self.confidence <= 1.0:
            raise ValueError("region confidence must be within [0, 1]")


@dataclass(frozen=True, slots=True)
class OcrBlock:
    """One recognized text fragment with normalized geometry and stable address.

    ``source_start``/``source_end`` are Unicode scalar ranges into the block's own
    ``source_text``. ``ordinal`` is the block's reading position within one page
    (0-based and dense); ``order_source`` records who fixed that order so a later
    manual reorder survives a re-run of OCR.
    """

    source_text: str
    polygon: Polygon
    bbox: Bbox
    writing_mode: WritingMode
    confidence: float
    locator: str
    ordinal: int
    order_source: OrderSource = "rtl_sort"
    container_path: ContainerPath = ()
    page_index: int = 0
    source_start: int = 0
    source_end: int = -1

    def __post_init__(self) -> None:
        if not 0.0 <= self.confidence <= 1.0:
            raise ValueError("block confidence must be within [0, 1]")
        if self.source_end == -1:
            object.__setattr__(self, "source_end", len(self.source_text))


@dataclass(frozen=True, slots=True)
class OcrPageResult:
    """The full OCR output for one page.

    ``blocks`` is in final reading order. ``needs_review`` is true when the sorter
    was unsure; the caller must then keep ``order_source=user`` edits authoritative.
    ``warnings`` carries every non-fatal observation, including low confidence and
    missing-model pauses that were downgraded to a kept-original result.
    """

    page_index: int
    width: int
    height: int
    reading_direction: ReadingDirection
    blocks: tuple[OcrBlock, ...] = ()
    warnings: tuple[OcrWarning, ...] = ()
    needs_review: bool = False

    def as_dict(self) -> dict[str, Any]:
        """Projection used by the registration handler and the driver evidence."""

        return {
            "page_index": self.page_index,
            "width": self.width,
            "height": self.height,
            "reading_direction": self.reading_direction,
            "needs_review": self.needs_review,
            "blocks": [
                {
                    "source_text": block.source_text,
                    "polygon": [list(point) for point in block.polygon],
                    "bbox": list(block.bbox),
                    "writing_mode": block.writing_mode,
                    "confidence": block.confidence,
                    "locator": block.locator,
                    "ordinal": block.ordinal,
                    "order_source": block.order_source,
                    "container_path": list(block.container_path),
                    "page_index": block.page_index,
                    "source_start": block.source_start,
                    "source_end": block.source_end,
                }
                for block in self.blocks
            ],
            "warnings": [
                {"code": warning.code, "message": warning.message}
                for warning in self.warnings
            ],
        }
