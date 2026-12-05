"""Text-layer extraction with pdfplumber.

Each page yields its text-layer presence, raster-image presence and a list of
line fragments. A line's rectangle is normalized to the upright page (top-left
origin, ``[0, 1]``) over PDF points, so rotation and render DPI never move it.
pdfplumber reports word coordinates in the upright frame but applies the page
``/Rotate`` about the MediaBox center, while pdfium (and therefore the rendered
ink the OCR stages consume) rotates about the CropBox center. Those frames agree
only when the CropBox is centered on the rotation axis; an off-center CropBox on
a rotated page would store positions up to the full page height away. The word
coordinates are therefore re-projected through content space (see
``geometry.mediabox_to_cropbox_upright``) so a rotated, cropped page's stored
positions always agree with the rendered ink and the ``PageInfo`` upright
dimensions.

Known base-library behaviour, not fixed here: on 180°/270° rotations pdfplumber
reports words in reversed reading order (``knI`` for ``Ink``), so those pages'
line fragments keep the reversed character order. The upright geometry is still
correct; a fix belongs to the text-layer post-processing, not this ticket.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from .errors import DependencyError, UnsupportedPdfError
from .geometry import mediabox_to_cropbox_upright, upright_dimensions
from .render import read_geometries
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


def _line_bbox(
    words: list[dict],
    mediabox: tuple[float, float, float, float],
    cropbox: tuple[float, float, float, float],
    rotation: int,
    upright_width: float,
    upright_height: float,
) -> tuple[float, float, float, float]:
    """One line's rectangle, normalized to the upright CropBox.

    Each word's four corners are re-projected from pdfplumber's upright MediaBox
    frame into the renderer's upright CropBox frame (rotating about the CropBox
    center), then their axis-aligned bounds are normalized over the upright
    dimensions.
    """

    corners = [
        mediabox_to_cropbox_upright((x, y), mediabox, cropbox, rotation)
        for word in words
        for x, y in (
            (word["x0"], word["top"]),
            (word["x0"], word["bottom"]),
            (word["x1"], word["top"]),
            (word["x1"], word["bottom"]),
        )
    ]
    xs = [point[0] for point in corners]
    ys = [point[1] for point in corners]
    return (
        min(xs) / upright_width,
        min(ys) / upright_height,
        max(xs) / upright_width,
        max(ys) / upright_height,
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


def _extract_one(
    page,
    page_index: int,
    mediabox: tuple[float, float, float, float],
    cropbox: tuple[float, float, float, float],
    rotation: int,
) -> ExtractedPage:
    """Extract one opened page's signals and line fragments."""

    text = page.extract_text() or ""
    has_text = bool(text.strip())
    has_image = bool(getattr(page, "images", ()))
    words = page.extract_words()
    lines: tuple[ExtractedLine, ...] = ()
    if has_text:
        upright_width, upright_height = upright_dimensions(cropbox, rotation)
        grouped = _group_into_lines(words)
        lines = tuple(
            ExtractedLine(
                text=" ".join(word["text"] for word in group),
                bbox=_line_bbox(
                    group, mediabox, cropbox, rotation, upright_width, upright_height
                ),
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


def extract_page(
    pdf_path: Path,
    page_index: int,
    mediabox: tuple[float, float, float, float],
    cropbox: tuple[float, float, float, float],
    rotation: int,
) -> ExtractedPage:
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
            return _extract_one(pages[0], page_index, mediabox, cropbox, rotation)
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

    geometries = read_geometries(pdf_path)
    pdfplumber = _pdfplumber()
    try:
        document = pdfplumber.open(pdf_path)
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedPdfError(str(error)) from error
    parsed = False
    try:
        pages = tuple(document.pages)
        parsed = True
        return tuple(
            _extract_one(
                page,
                page_index,
                geometries[page_index].mediabox,
                geometries[page_index].cropbox,
                geometries[page_index].rotation,
            )
            for page_index, page in enumerate(pages)
        )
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
