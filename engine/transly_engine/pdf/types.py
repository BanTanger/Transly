"""Closed PDF-capability domain types.

Coordinates follow the OCR convention: a polygon and bbox are normalized to the
upright page (top-left origin, ``0 <= x <= 1``, ``0 <= y <= 1``) after applying
the page CropBox and rotation (see ``docs/design/15-data-model.md`` §2.5). The
normalization is over PDF points, never render pixels, so a different render DPI
or a display scale change never alters the stored geometry.

A cross-page sentence is one ``PdfSegment`` holding several ``PdfTextBlock``
fragments, each on its own page; the blocks share the segment's ``source_text``
and carry disjoint ``[source_start, source_end)`` Unicode-scalar ranges.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Literal

from transly_engine.ocr.types import Bbox, ContainerPath, Polygon, WritingMode

__all__ = [
    "PageClass",
    "PageInfo",
    "PdfRenderResult",
    "PdfSegment",
    "PdfTextBlock",
    "PdfWarning",
]

PageClass = Literal["born_digital", "scanned", "mixed"]

# Warning codes are the frozen WarningCode enum. The PDF capability reuses
# OCR_LOW_CONFIDENCE (scanned region OCR was weak) and ASSET_MISSING (a rendered
# page could not be written); the rest are other tickets' vocabulary.
OCR_LOW_CONFIDENCE = "OCR_LOW_CONFIDENCE"
ASSET_MISSING = "ASSET_MISSING"


@dataclass(frozen=True, slots=True)
class PdfWarning:
    """One non-fatal PDF observation, mapped to a frozen WarningCode."""

    code: str
    message: str


@dataclass(frozen=True, slots=True)
class PdfTextBlock:
    """One text-layer fragment with normalized geometry and a stable address.

    ``source_start``/``source_end`` are Unicode-scalar ranges into the owning
    segment's ``source_text``. ``locator`` is the durable ``pdf:page:<n>:...``
    address that keeps a block stable across re-runs. ``page_index`` names the
    PDF page (0-based); a cross-page sentence spans several blocks with
    different ``page_index`` values.
    """

    source_text: str
    polygon: Polygon
    bbox: Bbox
    writing_mode: WritingMode
    locator: str
    page_index: int
    confidence: float = 1.0
    container_path: ContainerPath = ()
    source_start: int = 0
    source_end: int = -1

    def __post_init__(self) -> None:
        if self.source_end == -1:
            object.__setattr__(self, "source_end", len(self.source_text))
        if not 0.0 <= self.confidence <= 1.0:
            raise ValueError("block confidence must be within [0, 1]")

    def as_dict(self) -> dict[str, Any]:
        return {
            "source_text": self.source_text,
            "polygon": [list(point) for point in self.polygon],
            "bbox": list(self.bbox),
            "writing_mode": self.writing_mode,
            "locator": self.locator,
            "page_index": self.page_index,
            "confidence": self.confidence,
            "container_path": list(self.container_path),
            "source_start": self.source_start,
            "source_end": self.source_end,
        }


@dataclass(frozen=True, slots=True)
class PdfSegment:
    """One assembled translation unit: a sentence and its layout fragments.

    ``source_text`` is the full sentence text; ``blocks`` are its fragments in
    reading order. A cross-page sentence has a single ``PdfSegment`` with
    several blocks whose ``page_index`` differs; the per-block source ranges
    tile the sentence exactly once.
    """

    source_text: str
    blocks: tuple[PdfTextBlock, ...]
    origin_key: str

    def as_dict(self) -> dict[str, Any]:
        return {
            "source_text": self.source_text,
            "origin_key": self.origin_key,
            "blocks": [block.as_dict() for block in self.blocks],
        }


@dataclass(frozen=True, slots=True)
class PageInfo:
    """One page's classification, geometry and rendered image.

    ``cropbox`` is the source CropBox in PDF points (bottom-left origin) before
    rotation; ``rotation`` is the page ``/Rotate`` in degrees; ``upright_width``
    and ``upright_height`` are the page dimensions after applying both.
    ``page_class`` separates born-digital, scanned and mixed pages.
    ``rendered_image`` names the upright render the OCR stages consume.
    """

    page_index: int
    cropbox: tuple[float, float, float, float]
    rotation: int
    upright_width: float
    upright_height: float
    page_class: PageClass
    rendered_image: str
    text_blocks: tuple[PdfTextBlock, ...] = ()
    needs_ocr: bool = False

    def as_dict(self) -> dict[str, Any]:
        return {
            "page_index": self.page_index,
            "cropbox": list(self.cropbox),
            "rotation": self.rotation,
            "upright_width": self.upright_width,
            "upright_height": self.upright_height,
            "page_class": self.page_class,
            "rendered_image": self.rendered_image,
            "needs_ocr": self.needs_ocr,
            "text_blocks": [block.as_dict() for block in self.text_blocks],
        }


@dataclass(frozen=True, slots=True)
class PdfRenderResult:
    """The full output of one ``render_pages`` run.

    ``pages`` are in source order; ``segments`` are the cross-page sentence
    assemblies in final reading order. ``translated_pdf`` names the assembled
    translated PDF when a translation map was supplied (the fixture seam); it is
    ``None`` for the product's translate-then-export flow. ``warnings`` carry
    every non-fatal observation so the stage result never hides a downgrade.
    """

    pages: tuple[PageInfo, ...]
    segments: tuple[PdfSegment, ...]
    warnings: tuple[PdfWarning, ...] = ()
    translated_pdf: str | None = None

    def as_dict(self) -> dict[str, Any]:
        return {
            "pages": [page.as_dict() for page in self.pages],
            "segments": [segment.as_dict() for segment in self.segments],
            "translated_pdf": self.translated_pdf,
            "warnings": [
                {"code": warning.code, "message": warning.message}
                for warning in self.warnings
            ],
        }
