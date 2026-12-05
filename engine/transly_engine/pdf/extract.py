"""Text-layer extraction with pdfplumber.

Each page yields its text-layer presence, raster-image presence and a list of
line fragments. A line's rectangle is normalized to the upright page (top-left
origin, ``[0, 1]``) over PDF points, so rotation and render DPI never move it.
pdfplumber already reports coordinates in the upright frame (it applies the page
rotation); the CropBox offset is folded in by pdfplumber's layout, and the
normalization here divides by the upright dimensions.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from .errors import DependencyError, UnsupportedPdfError
from .geometry import normalize_rect
from .types import PdfTextBlock, WritingMode

__all__ = ["ExtractedLine", "ExtractedPage", "extract_pages"]


def _pdfplumber():
    try:
        import pdfplumber
    except ImportError as error:  # pragma: no cover - guarded import
        raise DependencyError("pdfplumber") from error
    return pdfplumber


@dataclass(frozen=True, slots=True)
class ExtractedLine:
    """One line fragment: text and its normalized upright rectangle."""

    text: str
    bbox: tuple[float, float, float, float]
    writing_mode: WritingMode


@dataclass(frozen=True, slots=True)
class ExtractedPage:
    """One page's extraction signals and line fragments."""

    page_index: int
    width: float
    height: float
    has_text: bool
    has_image: bool
    lines: tuple[ExtractedLine, ...]


def _writing_mode(direction: str, upright: bool) -> WritingMode:
    if direction in ("ttb", "btt") or not upright:
        return "vertical_rl"
    if direction == "rtl":
        return "horizontal_rtl"
    return "horizontal_ltr"


def _line_bbox(words: list[dict], width: float, height: float) -> tuple[float, float, float, float]:
    x0 = min(word["x0"] for word in words)
    top = min(word["top"] for word in words)
    x1 = max(word["x1"] for word in words)
    bottom = max(word["bottom"] for word in words)
    return normalize_rect(x0, top, x1, bottom, width, height)


def _group_into_lines(words: list[dict]) -> list[list[dict]]:
    """Group words into reading lines by their top coordinate.

    Words share a line when their vertical spans overlap; a new line starts when
    a word's top jumps below the running line's bottom. This reproduces visual
    line order without depending on pdfplumber's line algorithm.
    """

    if not words:
        return []
    ordered = sorted(words, key=lambda word: (round(word["top"], 1), word["x0"]))
    lines: list[list[dict]] = [[ordered[0]]]
    for word in ordered[1:]:
        current = lines[-1]
        line_bottom = max(item["bottom"] for item in current)
        if word["top"] >= line_bottom:
            lines.append([word])
        else:
            current.append(word)
    return lines


def extract_pages(pdf_path: Path) -> tuple[ExtractedPage, ...]:
    """Extract every page's signals and line fragments.

    Raises ``UnsupportedPdfError`` for an unopenable or encrypted source and
    ``DependencyError`` when pdfplumber is not importable.
    """

    pdfplumber = _pdfplumber()
    try:
        document = pdfplumber.open(pdf_path)
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedPdfError(str(error)) from error
    pages: list[ExtractedPage] = []
    try:
        for page_index, page in enumerate(document.pages):
            text = page.extract_text() or ""
            has_text = bool(text.strip())
            has_image = bool(getattr(page, "images", ()))
            words = page.extract_words()
            lines: tuple[ExtractedLine, ...] = ()
            if has_text:
                grouped = _group_into_lines(words)
                lines = tuple(
                    ExtractedLine(
                        text=" ".join(word["text"] for word in group),
                        bbox=_line_bbox(group, page.width, page.height),
                        writing_mode=_writing_mode(
                            group[0].get("direction", "ltr"), group[0].get("upright", True)
                        ),
                    )
                    for group in grouped
                )
            pages.append(
                ExtractedPage(
                    page_index=page_index,
                    width=page.width,
                    height=page.height,
                    has_text=has_text,
                    has_image=has_image,
                    lines=lines,
                )
            )
    finally:
        document.close()
    return tuple(pages)


def make_text_blocks(lines: tuple[ExtractedLine, ...], page_index: int) -> tuple[PdfTextBlock, ...]:
    """Turn one page's extracted lines into PDF text blocks with locators."""

    blocks: list[PdfTextBlock] = []
    for ordinal, line in enumerate(lines):
        x0, y0, x1, y1 = line.bbox
        polygon = ((x0, y0), (x1, y0), (x1, y1), (x0, y1))
        locator = f"pdf:page:{page_index}:line:{ordinal}"
        blocks.append(
            PdfTextBlock(
                source_text=line.text,
                polygon=polygon,
                bbox=line.bbox,
                writing_mode=line.writing_mode,
                locator=locator,
                page_index=page_index,
                container_path=(page_index, 0, 0, ordinal),
            )
        )
    return tuple(blocks)
