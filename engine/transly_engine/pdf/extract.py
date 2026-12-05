"""Text-layer extraction with pdfplumber.

Each page yields its text-layer presence, raster-image presence and a list of
line fragments. A line's rectangle is normalized to the upright page (top-left
origin, ``[0, 1]``) over PDF points, so rotation and render DPI never move it.
pdfplumber reports word coordinates in the upright frame (it applies the page
rotation) but against the full MediaBox; the CropBox origin and dimensions are
applied here so a cropped page's stored positions agree with the rendered ink
and the ``PageInfo`` upright dimensions, never the MediaBox.

Known base-library behaviour, not fixed here: on 180°/270° rotations pdfplumber
reports words in reversed reading order (``knI`` for ``Ink``), so those pages'
line fragments keep the reversed character order. The upright geometry is still
correct; a fix belongs to the text-layer post-processing, not this ticket.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from .errors import DependencyError, UnsupportedPdfError
from .types import PdfTextBlock, WritingMode

__all__ = ["ExtractedLine", "ExtractedPage", "extract_page", "extract_pages"]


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


def _crop_frame(page) -> tuple[float, float, float, float]:
    """The upright CropBox as ``(left, top, width, height)`` in top-left points.

    pdfplumber's ``page.cropbox`` is already the upright CropBox in top-left
    points (``_invert_box`` flips the PDF bottom-left origin before exposing it),
    so ``cropbox[1]`` is the top edge. The CropBox dimensions are its own size,
    so a cropped page normalizes against its CropBox rather than the MediaBox.
    An asymmetric CropBox (top edge differs from ``MediaBox.height - bottom``)
    must therefore use ``cropbox[1]`` directly.
    """

    x0, top, x1, bottom = page.cropbox
    return x0, top, x1 - x0, bottom - top


def _line_bbox(
    words: list[dict], left: float, top: float, width: float, height: float
) -> tuple[float, float, float, float]:
    x0 = min(word["x0"] for word in words)
    line_top = min(word["top"] for word in words)
    x1 = max(word["x1"] for word in words)
    bottom = max(word["bottom"] for word in words)
    return _normalize(x0, line_top, x1, bottom, left, top, width, height)


def _normalize(
    x0: float,
    top: float,
    x1: float,
    bottom: float,
    left: float,
    top_edge: float,
    width: float,
    height: float,
) -> tuple[float, float, float, float]:
    """Normalize a MediaBox top-left rectangle onto the upright CropBox."""

    if width <= 0 or height <= 0:
        raise ValueError("upright CropBox width/height must be positive")
    return (
        (x0 - left) / width,
        (top - top_edge) / height,
        (x1 - left) / width,
        (bottom - top_edge) / height,
    )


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


def _extract_one(page, page_index: int) -> ExtractedPage:
    """Extract one opened page's signals and line fragments."""

    text = page.extract_text() or ""
    has_text = bool(text.strip())
    has_image = bool(getattr(page, "images", ()))
    words = page.extract_words()
    lines: tuple[ExtractedLine, ...] = ()
    if has_text:
        left, top, width, height = _crop_frame(page)
        grouped = _group_into_lines(words)
        lines = tuple(
            ExtractedLine(
                text=" ".join(word["text"] for word in group),
                bbox=_line_bbox(group, left, top, width, height),
                writing_mode=_writing_mode(
                    group[0].get("direction", "ltr"), group[0].get("upright", True)
                ),
            )
            for group in grouped
        )
    return ExtractedPage(
        page_index=page_index,
        width=page.width,
        height=page.height,
        has_text=has_text,
        has_image=has_image,
        lines=lines,
    )


def extract_page(pdf_path: Path, page_index: int) -> ExtractedPage:
    """Extract one page's signals and line fragments.

    Only the requested page is parsed, so a malformed sibling page never revokes
    this one. Raises ``UnsupportedPdfError`` for an unopenable or encrypted
    source, a page beyond the document, or a page whose text layer cannot be
    read.
    """

    pdfplumber = _pdfplumber()
    try:
        # pdfplumber's ``pages`` filter is 1-based and restricts construction to
        # the requested page, so a malformed sibling page is never built (its
        # ``/MediaBox`` is not read).
        document = pdfplumber.open(pdf_path, pages=[page_index + 1])
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedPdfError(str(error)) from error
    parsed = False
    try:
        try:
            pages = document.pages
        except Exception as error:  # noqa: BLE001 - a corrupt page is isolated
            raise UnsupportedPdfError(f"page {page_index}: {error}") from error
        if not pages:
            raise UnsupportedPdfError(f"page {page_index} is beyond the document")
        parsed = True
        try:
            return _extract_one(pages[0], page_index)
        except Exception as error:  # noqa: BLE001 - a corrupt page is isolated
            raise UnsupportedPdfError(f"page {page_index}: {error}") from error
    finally:
        # A document whose requested page failed to parse is never closed:
        # pdfplumber's ``close()`` re-parses every page and would re-raise the
        # malformed page's ``IndexError``, masking the classified failure above.
        if parsed:
            document.close()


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
    parsed = False
    try:
        pages = tuple(document.pages)
        parsed = True
        return tuple(_extract_one(page, page_index) for page_index, page in enumerate(pages))
    except Exception as error:  # noqa: BLE001 - a corrupt page is classified
        raise UnsupportedPdfError(str(error)) from error
    finally:
        # Close only when the page table was materialized: a failed page-table
        # parse re-raises inside ``close()`` (it re-parses every page), so it is
        # never closed and can never mask the classified failure above.
        if parsed:
            document.close()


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
