"""Per-page classification: born-digital, scanned or mixed.

A page is born-digital when it has a text layer and no raster image; scanned
when it has no text layer (the content is a raster image); mixed when it has
both a text layer and embedded raster images. The decision is over the presence
signals the extractors report, so it stays a pure function the tests can pin
down without opening a PDF.
"""

from __future__ import annotations

from .types import PageClass

__all__ = ["classify_page", "needs_ocr"]


def classify_page(*, has_text: bool, has_image: bool) -> PageClass:
    """Classify one page from its text-layer and image-presence signals."""

    if has_text and has_image:
        return "mixed"
    if has_text:
        return "born_digital"
    return "scanned"


def needs_ocr(page_class: PageClass) -> bool:
    """Whether the page must run the OCR stages.

    Only a pure text layer skips OCR; scanned pages carry no text layer and
    mixed pages have raster regions that must be recognized, so both need it.
    """

    return page_class != "born_digital"
