"""Translated-PDF assembly with pypdf (no PyMuPDF).

Each page is cloned from the source so its CropBox, rotation and MediaBox are
preserved; the translated glyph layer is drawn with reportlab (a real embedded
CJK font, readable by every PDF reader) and merged onto the clone with pypdf. A
page whose blocks have no translation is copied unchanged, never dropped, so a
scanned page keeps its raster content until the OCR/backfill stages replace it.
"""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path

from .errors import DependencyError, UnsupportedPdfError
from .geometry import upright_dimensions, upright_to_source
from .types import PageInfo

__all__ = ["run_assemble_pdf"]

# The reportlab font the glyph layer draws. Resolved lazily so importing this
# module never loads a font runtime.
_FONT_NAME: str | None = None


def _pypdf():
    try:
        from pypdf import PdfReader, PdfWriter
    except ImportError as error:  # pragma: no cover - guarded import
        raise DependencyError("pypdf") from error
    return PdfReader, PdfWriter


def _reportlab():
    try:
        from reportlab.pdfgen import canvas
    except ImportError as error:  # pragma: no cover - guarded import
        raise DependencyError("reportlab") from error
    return canvas


def _cjk_font_name() -> str:
    """The reportlab font name with full CJK coverage, resolved once.

    Prefers the bundled T14 font (``assets/fonts``, the same resolver the image
    pipeline uses) so the PDF glyph layer and the image typeset agree; when the
    bundled binary is absent (the test environment) it falls back to reportlab's
    built-in STSong-Light CID font, so a CJK translation never renders as tofu.
    """

    global _FONT_NAME
    if _FONT_NAME is not None:
        return _FONT_NAME
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.cidfonts import UnicodeCIDFont
    from transly_engine.image.fonts import bundled_font_dir

    font_dir = bundled_font_dir()
    if font_dir is not None:
        for pattern in ("*.ttf", "*.ttc", "*.otf"):
            candidates = sorted(Path(font_dir).glob(pattern))
            if candidates:
                from reportlab.pdfbase.ttfonts import TTFont

                pdfmetrics.registerFont(TTFont("TranslyCjk", str(candidates[0])))
                _FONT_NAME = "TranslyCjk"
                return _FONT_NAME
    pdfmetrics.registerFont(UnicodeCIDFont("STSong-Light"))
    _FONT_NAME = "STSong-Light"
    return _FONT_NAME


def _draw_overlay(
    overlay_path: Path,
    page: PageInfo,
    translations: Mapping[str, str],
) -> bool:
    """Write one page's translated glyph overlay; return whether it has ink."""

    canvas = _reportlab()
    crop_w = page.cropbox[2] - page.cropbox[0]
    crop_h = page.cropbox[3] - page.cropbox[1]
    upright_w, upright_h = upright_dimensions(page.cropbox, page.rotation)
    drawn = False
    c = canvas.Canvas(str(overlay_path), pagesize=(crop_w, crop_h))
    c.setFont(_cjk_font_name(), 10)
    for block in page.text_blocks:
        translation = translations.get(block.locator)
        if not translation:
            continue
        x0, y0, x1, y1 = block.bbox
        # Top-left of the block in upright points, then back into content space.
        upright_x = x0 * upright_w
        upright_y = y0 * upright_h
        content_x, content_y = upright_to_source(
            (upright_x, upright_y), page.cropbox, page.rotation
        )
        # Baseline sits near the bottom of the block's upright box.
        block_height = (y1 - y0) * upright_h
        baseline = content_y + max(block_height - 10.0, 2.0)
        c.drawString(content_x, baseline, translation)
        drawn = True
    c.showPage()
    c.save()
    return drawn


def run_assemble_pdf(
    pdf_path: Path,
    pages: tuple[PageInfo, ...],
    translations: Mapping[str, str],
    output_dir: Path,
) -> Path:
    """Assemble the translated PDF and return its path.

    Raises ``UnsupportedPdfError`` for an unopenable source and ``DependencyError``
    when pypdf or reportlab is missing. The output always has one page per source
    page, in order, so a scanned or mixed page can never vanish.
    """

    PdfReader, PdfWriter = _pypdf()
    try:
        reader = PdfReader(str(pdf_path))
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedPdfError(str(error)) from error

    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    writer = PdfWriter()
    for page in pages:
        if page.page_index >= len(reader.pages):
            raise UnsupportedPdfError(f"page {page.page_index} is beyond the source")
        cloned = writer.add_page(reader.pages[page.page_index])
        overlay_path = output_dir / f"overlay-{page.page_index:04d}.pdf"
        if _draw_overlay(overlay_path, page, translations):
            overlay_reader = PdfReader(str(overlay_path))
            cloned.merge_page(overlay_reader.pages[0])
    output = output_dir / "translated.pdf"
    with output.open("wb") as stream:
        writer.write(stream)
    if not output.is_file() or output.stat().st_size == 0:
        raise UnsupportedPdfError("assembly produced no bytes")
    return output
