"""Closed image-capability domain types.

Coordinates follow the OCR convention: a polygon and bbox are normalized to the
upright page (top-left origin, ``0 <= x <= 1``, ``0 <= y <= 1``). The image
capability consumes OCR blocks and the translate/keyword decision per block, then
produces a repaired clean plate, a typeset text layer and export files. Every
diagnostic (overflow, missing glyph, long text, vertical punctuation) is a
locatable ``QaIssue`` keyed by the block's stable locator, never a silent crop,
a shrunk font or a disabled check.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Literal

from transly_engine.ocr.types import Bbox, Polygon, WritingMode

__all__ = [
    "ImageBlock",
    "PageInput",
    "QaIssue",
    "RepairDecision",
    "RepairResult",
    "TypesetResult",
]

RepairStrategy = Literal["color", "lama", "protected"]
QaCode = Literal["OVERFLOW", "MISSING_GLYPH", "LONG_TEXT", "VERTICAL_PUNCTUATION"]


@dataclass(frozen=True, slots=True)
class ImageBlock:
    """One text region to erase and re-render.

    ``translation`` is empty for a block the pipeline could not translate;
    ``keyword_blocked`` marks a block the keyword screen refused. Both are
    protected: their original pixels must survive repair unchanged.
    """

    locator: str
    source_text: str
    translation: str
    polygon: Polygon
    bbox: Bbox
    writing_mode: WritingMode
    keyword_blocked: bool = False

    @property
    def protected(self) -> bool:
        return self.keyword_blocked or not self.translation


@dataclass(frozen=True, slots=True)
class PageInput:
    """Everything the repair/typeset/export stages need for one page."""

    image_path: Path
    width: int
    height: int
    blocks: tuple[ImageBlock, ...]


@dataclass(frozen=True, slots=True)
class RepairDecision:
    """The per-block erase decision and the strategy that served it."""

    locator: str
    strategy: RepairStrategy
    protected: bool


@dataclass(frozen=True, slots=True)
class QaIssue:
    """One locatable typeset diagnostic, never a silent fix."""

    locator: str
    code: QaCode
    message: str


@dataclass(frozen=True, slots=True)
class RepairResult:
    """The outcome of one ``repair_image`` run."""

    clean_plate_path: Path
    decisions: tuple[RepairDecision, ...]

    def as_dict(self) -> dict:
        return {
            "clean_plate_path": str(self.clean_plate_path),
            "decisions": [
                {
                    "locator": decision.locator,
                    "strategy": decision.strategy,
                    "protected": decision.protected,
                }
                for decision in self.decisions
            ],
        }


@dataclass(frozen=True, slots=True)
class TypesetResult:
    """The outcome of one ``typeset`` run.

    ``mask_path`` is the uncropped glyph ink mask at full page resolution: every
    pixel the typesetter drew, so QA can detect ink that spilled outside a block
    region instead of trusting the advance-based layout alone.
    """

    rendered_path: Path
    mask_path: Path
    ink_pixels: int
    issues: tuple[QaIssue, ...]

    def as_dict(self) -> dict:
        return {
            "rendered_path": str(self.rendered_path),
            "mask_path": str(self.mask_path),
            "ink_pixels": self.ink_pixels,
            "issues": [
                {"locator": issue.locator, "code": issue.code, "message": issue.message}
                for issue in self.issues
            ],
        }
