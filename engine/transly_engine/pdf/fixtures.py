"""Deterministic PDF fixtures for the test suite and the driver.

The fixtures are real PDFs built with reportlab, so every one of pdfplumber,
pypdfium2 and pypdf can open them. They cover the five cases the driver and the
pytest suite exercise: born-digital (text layer only), scanned (raster only),
mixed (text + raster), rotated (90°) and cross-page (one sentence split across a
page boundary). The texts and positions are fixed so the assertions are
reproducible.
"""

from __future__ import annotations

import json
from pathlib import Path

__all__ = [
    "build_born_digital_pdf",
    "build_cross_page_pdf",
    "build_cropped_pdf",
    "build_malformed_pdf",
    "build_mixed_pdf",
    "build_rotated_pdf",
    "build_scanned_pdf",
    "build_shifted_mediabox_pdf",
    "configure_test_fixtures",
    "test_fixtures_dir",
    "write_ocr_fixture",
    "write_scanned_page_image",
]

PAGE_WIDTH = 612.0
PAGE_HEIGHT = 792.0

_TEST_FIXTURES_DIR: Path | None = None


def configure_test_fixtures(directory: Path | str | None) -> None:
    """Set (or clear) the fixture directory for the PDF test seam."""

    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    """The configured fixture directory, or ``None`` in a product engine."""

    return _TEST_FIXTURES_DIR


def _reportlab():
    from reportlab.pdfgen import canvas

    return canvas


def _draw_ink_image(path: Path, width: int, height: int) -> Path:
    """Write a raster 'scanned page' image: dark bars on a light background."""

    from PIL import Image

    image = Image.new("L", (width, height), 245)
    pixels = image.load()
    for y in range(height):
        for x in range(width):
            if 40 <= y < 60 or 200 <= y < 220:
                pixels[x, y] = 30
    image.save(path)
    return path


def write_scanned_page_image(directory: Path) -> Path:
    """Write the shared scanned-page raster used by scanned and mixed fixtures."""

    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    return _draw_ink_image(directory / "scanned-page.png", 400, 300)


# The scanned-page raster is drawn at 400x300 into the page at (72, 400), so its
# two ink bars land at fixed upright positions. The synthetic OCR detector
# fixture names those bars in the rendered image's coordinate space (DEFAULT_SCALE
# 2x of the 612x792 page) with deterministic text, so the scanned and mixed pages
# recognize reproducible lines without real weights.
_OCR_PAGE_WIDTH = int(PAGE_WIDTH * 2)
_OCR_PAGE_HEIGHT = int(PAGE_HEIGHT * 2)


def write_ocr_fixture(directory: Path) -> Path:
    """Write the synthetic OCR detector fixture for the scanned/mixed pages.

    The fixture carries two horizontal ink bars (the bars ``_draw_ink_image``
    paints) with deterministic English text, so the OCR bridge produces
    ``pdf:page:<n>:ocr:0`` and ``pdf:page:<n>:ocr:1`` blocks.
    """

    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    data = {
        "page": {"width": _OCR_PAGE_WIDTH, "height": _OCR_PAGE_HEIGHT},
        "reading_direction": "ltr",
        "source_lang": "en",
        "regions": [
            {
                "panel": 0,
                "bubble": 0,
                "line": 0,
                "polygon": [[144, 264], [944, 264], [944, 304], [144, 304]],
                "confidence": 0.98,
                "text": "Scanned line one.",
            },
            {
                "panel": 0,
                "bubble": 0,
                "line": 1,
                "polygon": [[144, 584], [944, 584], [944, 624], [144, 624]],
                "confidence": 0.98,
                "text": "Scanned line two.",
            },
        ],
    }
    path = directory / "ocr-scanned.detector.json"
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


def build_born_digital_pdf(path: Path) -> Path:
    """A one-page PDF with a text layer and no raster image."""

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(72, 720, "Hello world.")
    c.drawString(72, 680, "This is a born-digital page.")
    c.showPage()
    c.save()
    return path


def build_scanned_pdf(path: Path) -> Path:
    """A one-page PDF with only a raster image and no text layer."""

    image = write_scanned_page_image(Path(path).parent)
    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.drawImage(str(image), 72, 400, width=400, height=300)
    c.showPage()
    c.save()
    return path


def build_mixed_pdf(path: Path) -> Path:
    """A one-page PDF with both a text layer and a raster image."""

    image = write_scanned_page_image(Path(path).parent)
    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(72, 720, "Caption above the image.")
    c.drawImage(str(image), 72, 400, width=400, height=300)
    c.showPage()
    c.save()
    return path


def build_rotated_pdf(path: Path) -> Path:
    """A one-page born-digital PDF rotated 90 degrees."""

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(72, 720, "Rotated text.")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    reader = PdfReader(str(path))
    page = reader.pages[0]
    page.rotate(90)
    writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)
    return path


def build_cross_page_pdf(path: Path) -> Path:
    """A two-page PDF whose one sentence spans the page boundary."""

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(72, 720, "This is a sentence that spans")
    c.showPage()
    c.drawString(72, 720, "across the two pages.")
    c.showPage()
    c.save()
    return path


def build_malformed_pdf(path: Path) -> Path:
    """A two-page PDF whose second page has a malformed ``/MediaBox``.

    Page 1 is a normal born-digital page; page 2 carries a three-element
    ``/MediaBox`` array, which pdfplumber rejects with an unclassified
    ``IndexError`` while pdfium tolerates. It exercises per-page isolation: page
    1's segments survive and page 2 is marked for OCR with an ``ASSET_MISSING``
    warning instead of revoking the whole document.
    """

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(72, 720, "Good page text.")
    c.showPage()
    c.drawString(72, 720, "Broken page text.")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter
    from pypdf.generic import ArrayObject, NameObject, NumberObject

    writer = PdfWriter()
    pages = PdfReader(str(path)).pages
    pages[1][NameObject("/MediaBox")] = ArrayObject(
        [NumberObject(0), NumberObject(0), NumberObject(int(PAGE_WIDTH))]
    )
    for page in pages:
        writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)
    return path


def build_cropped_pdf(path: Path) -> Path:
    """A one-page born-digital PDF with an asymmetric CropBox.

    The text sits at content (200, 400), inside the CropBox (100, 100, 512, 500),
    so a stored position must normalize against the CropBox origin and size, not
    the MediaBox (612 x 792). The CropBox is deliberately asymmetric (its top
    edge is not ``MediaBox.height - bottom``), so the old
    ``page.height - cropbox_y1`` formula would place the stored top edge at the
    wrong point and the rendered-ink check catches it.
    """

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(200, 400, "Cropped text.")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    page = PdfReader(str(path)).pages[0]
    page.cropbox.lower_left = (100, 100)
    page.cropbox.upper_right = (512, 500)
    writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)
    return path


def build_shifted_mediabox_pdf(
    path: Path,
    rotation: int = 0,
    cropbox: tuple[float, float, float, float] | None = None,
) -> Path:
    """A one-page PDF whose MediaBox origin is non-zero.

    The MediaBox is ``[20 30 632 822]`` (origin ``(20, 30)``), so a naive
    origin round-trip that re-adds ``mediabox[:2]`` would shift every stored
    position by the origin. ``cropbox`` is a CropBox inside that shifted
    MediaBox and defaults to the MediaBox itself. The word is drawn at content
    ``(200, 400)``, which stays inside the CropBox for every rotation.
    """

    canvas = _reportlab()
    c = canvas.Canvas(str(path), pagesize=(PAGE_WIDTH, PAGE_HEIGHT))
    c.setFont("Helvetica", 24)
    c.drawString(200, 400, "Ink")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    page = PdfReader(str(path)).pages[0]
    page.mediabox.lower_left = (20, 30)
    page.mediabox.upper_right = (632, 822)
    if cropbox is None:
        cropbox = (20, 30, 632, 822)
    page.cropbox.lower_left = cropbox[:2]
    page.cropbox.upper_right = cropbox[2:]
    if rotation:
        page.rotate(rotation)
    writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)
    return path
