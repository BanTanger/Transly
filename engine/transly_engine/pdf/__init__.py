"""PDF capability: classification, text extraction, assembly and layout export.

The package opens a PDF with pypdfium2 (render), pdfplumber (text-layer
extraction) and pypdf (assembly) — never PyMuPDF — classifies each page as
born-digital, scanned or mixed, normalizes text coordinates to the upright page
after CropBox and rotation, and assembles cross-page sentences into single
segments. The heavy libraries (pypdfium2, pdfplumber, pypdf, reportlab) are
imported lazily inside the modules that use them, so importing this package never
loads a PDF runtime; a missing library surfaces as ``DependencyError`` at first
use.
"""

from __future__ import annotations

from .assemble import assemble_segments, split_sentences
from .classify import classify_page, needs_ocr
from .errors import (
    DependencyError,
    MissingModelError,
    PdfError,
    UnsupportedPdfError,
)
from .geometry import (
    ROTATIONS,
    bbox_of_polygon,
    normalize_rect,
    rotate_to_upright,
    upright_dimensions,
    upright_to_source,
)
from .pipeline import run_render_pages
from .ocr import run_page_ocr
from .types import (
    PageClass,
    PageInfo,
    PdfRenderResult,
    PdfSegment,
    PdfTextBlock,
    PdfWarning,
)

__all__ = [
    "DependencyError",
    "MissingModelError",
    "PageClass",
    "PageInfo",
    "PdfError",
    "PdfRenderResult",
    "PdfSegment",
    "PdfTextBlock",
    "PdfWarning",
    "ROTATIONS",
    "UnsupportedPdfError",
    "assemble_segments",
    "bbox_of_polygon",
    "classify_page",
    "needs_ocr",
    "normalize_rect",
    "rotate_to_upright",
    "run_render_pages",
    "run_page_ocr",
    "split_sentences",
    "upright_dimensions",
    "upright_to_source",
]
