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

# Point size the translated glyph layer draws at. The source text-layer block is
# typically 24pt, so a 10pt translation always fits inside its upright box.
_FONT_SIZE = 10.0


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


def _content_run_angle(
    writing_mode: str,
    cropbox: tuple[float, float, float, float],
    rotation: int,
) -> float:
    """The reportlab angle that draws the translation along the source run.

    The block's ``writing_mode`` names the rendered orientation, but the overlay
    is drawn in content space before the page ``/Rotate`` is applied. Mapping the
    rendered reading direction back through ``upright_to_source`` yields the
    content-space run; the result is snapped to its orientation (0 for a
    horizontal run, ±90 for a vertical run) so pdfplumber's reversed-reading
    quirk on 180°/270° pages never turns a horizontal run upside down.
    """

    if writing_mode == "horizontal_ltr":
        upright = (1.0, 0.0)
    elif writing_mode == "horizontal_rtl":
        upright = (-1.0, 0.0)
    else:  # vertical_rl
        upright = (0.0, 1.0)
    origin = upright_to_source((0.0, 0.0), cropbox, rotation)
    tip = upright_to_source(upright, cropbox, rotation)
    dx = tip[0] - origin[0]
    dy = tip[1] - origin[1]
    if abs(dy) > abs(dx):
        return 90.0 if dy > 0 else -90.0
    return 0.0


def _draw_overlay(
    overlay_path: Path,
    page: PageInfo,
    translations: Mapping[str, str],
    mediabox: tuple[float, float, float, float],
) -> bool:
    """Write one page's translated glyph overlay; return whether it has ink."""

    canvas = _reportlab()
    mb_w = mediabox[2] - mediabox[0]
    mb_h = mediabox[3] - mediabox[1]
    upright_w, upright_h = upright_dimensions(page.cropbox, page.rotation)
    font_name = _cjk_font_name()
    from reportlab.pdfbase import pdfmetrics

    _, descent = pdfmetrics.getAscentDescent(font_name, _FONT_SIZE)
    descent = abs(descent)
    drawn = False
    c = canvas.Canvas(str(overlay_path), pagesize=(mb_w, mb_h))
    c.setFont(font_name, _FONT_SIZE)
    for block in page.text_blocks:
        translation = translations.get(block.locator)
        if not translation:
            continue
        x0, y0, x1, y1 = block.bbox
        # The block bbox is normalized to the upright page. Map its four
        # corners back into the content stream's bottom-left space and take the
        # axis-aligned bounds; the baseline sits the font's descent above that
        # lower edge. Doing the descent offset in content space keeps it
        # perpendicular to the text run for every rotation, instead of pushing
        # a 90/270 column sideways along the run direction.
        corners = tuple(
            upright_to_source(
                (px * upright_w, py * upright_h), page.cropbox, page.rotation
            )
            for px, py in ((x0, y0), (x0, y1), (x1, y0), (x1, y1))
        )
        content_x = min(corner[0] for corner in corners)
        content_y = min(corner[1] for corner in corners)
        content_right = max(corner[0] for corner in corners)
        content_top = max(corner[1] for corner in corners)
        angle = _content_run_angle(block.writing_mode, page.cropbox, page.rotation)
        # The overlay is a full MediaBox page merged at the MediaBox origin, so
        # crop-relative content is shifted to the CropBox origin, preserving a
        # non-zero CropBox origin like the (100, 100) fixture.
        origin_x = content_x + page.cropbox[0]
        origin_y = content_y + page.cropbox[1]
        if angle == 0.0:
            # Horizontal run: the baseline sits one descent above the lower
            # edge, matching the source glyphs' descent line.
            c.drawString(origin_x, origin_y + descent, translation)
        elif angle > 0.0:
            # Vertical run reading up: the baseline is a vertical line one
            # descent left of the right (descent) edge, starting at the bottom.
            c.saveState()
            c.translate(
                origin_x + (content_right - content_x) - descent,
                origin_y,
            )
            c.rotate(angle)
            c.drawString(0.0, 0.0, translation)
            c.restoreState()
        else:
            # Vertical run reading down: the baseline is a vertical line one
            # descent right of the left (descent) edge, starting at the top.
            c.saveState()
            c.translate(
                origin_x + descent,
                origin_y + (content_top - content_y),
            )
            c.rotate(angle)
            c.drawString(0.0, 0.0, translation)
            c.restoreState()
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
        source_page = reader.pages[page.page_index]
        mediabox = (
            float(source_page.mediabox.left),
            float(source_page.mediabox.bottom),
            float(source_page.mediabox.right),
            float(source_page.mediabox.top),
        )
        cloned = writer.add_page(source_page)
        overlay_path = output_dir / f"overlay-{page.page_index:04d}.pdf"
        if _draw_overlay(overlay_path, page, translations, mediabox):
            overlay_reader = PdfReader(str(overlay_path))
            cloned.merge_page(overlay_reader.pages[0])
    output = output_dir / "translated.pdf"
    with output.open("wb") as stream:
        writer.write(stream)
    if not output.is_file() or output.stat().st_size == 0:
        raise UnsupportedPdfError("assembly produced no bytes")
    return output
