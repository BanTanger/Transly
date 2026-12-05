"""Deterministic PDF fixtures for the test suite and the driver.

The fixtures are real PDFs built with reportlab, so every one of pdfplumber,
pypdfium2 and pypdf can open them. They cover the five cases the driver and the
pytest suite exercise: born-digital (text layer only), scanned (raster only),
mixed (text + raster), rotated (90°) and cross-page (one sentence split across a
page boundary). The texts and positions are fixed so the assertions are
reproducible.
"""

from __future__ import annotations

from pathlib import Path

__all__ = [
    "build_born_digital_pdf",
    "build_cross_page_pdf",
    "build_mixed_pdf",
    "build_rotated_pdf",
    "build_scanned_pdf",
    "configure_test_fixtures",
    "test_fixtures_dir",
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
