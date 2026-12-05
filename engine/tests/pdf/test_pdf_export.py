"""Translated-PDF assembly: real output, page geometry preserved, no PyMuPDF."""

from __future__ import annotations

import tempfile
from pathlib import Path

import pytest
from pypdf import PdfReader

from transly_engine.pdf import run_render_pages
from transly_engine.pdf.export import run_assemble_pdf
from transly_engine.pdf.fixtures import (
    build_born_digital_pdf,
    build_mixed_pdf,
    build_scanned_pdf,
    write_ocr_fixture,
)

_LINE_0 = "pdf:page:0:line:0"
_OCR_0 = "pdf:page:0:ocr:0"


def test_assembled_pdf_is_a_real_readable_pdf():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_born_digital_pdf(directory / "born.pdf")
    result = run_render_pages(
        pdf_path, directory / "out", translations={_LINE_0: "Translated hello."}
    )
    reader = PdfReader(str(result.translated_pdf))
    assert len(reader.pages) == 1
    assert "Translated hello." in (reader.pages[0].extract_text() or "")


def test_cjk_translation_extracts_real_glyphs_not_tofu():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_born_digital_pdf(directory / "born.pdf")
    result = run_render_pages(
        pdf_path, directory / "out", translations={_LINE_0: "你好世界"}
    )
    reader = PdfReader(str(result.translated_pdf))
    extracted = reader.pages[0].extract_text() or ""
    assert "你好世界" in extracted
    # A missing-CJK font would emit the replacement "nnnn", never the real text.
    assert "nnnn" not in extracted


def test_assembled_pdf_preserves_page_geometry():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_born_digital_pdf(directory / "born.pdf")
    result = run_render_pages(
        pdf_path, directory / "out", translations={_LINE_0: "Translated hello."}
    )
    source = PdfReader(str(pdf_path))
    assembled = PdfReader(str(result.translated_pdf))
    assert assembled.pages[0].mediabox == source.pages[0].mediabox
    assert assembled.pages[0].rotation == source.pages[0].rotation


def test_mixed_page_assembles_without_dropping_the_page():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_mixed_pdf(directory / "mixed.pdf")
    fixture = write_ocr_fixture(directory)
    result = run_render_pages(
        pdf_path,
        directory / "out",
        translations={_LINE_0: "Translated caption."},
        ocr_fixture=fixture,
    )
    reader = PdfReader(str(result.translated_pdf))
    assert len(reader.pages) == 1
    assert reader.pages[0].images


def test_scanned_page_keeps_raster_when_no_translation():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_scanned_pdf(directory / "scan.pdf")
    fixture = write_ocr_fixture(directory)
    result = run_render_pages(
        pdf_path, directory / "out", ocr_fixture=fixture
    )
    # OCR recognizes the scanned ink, but with no translation the assembled
    # page is copied unchanged: its raster survives and the text layer is empty.
    assert result.pages[0].text_blocks
    translated = run_assemble_pdf(pdf_path, result.pages, {}, directory / "assembled")
    reader = PdfReader(str(translated))
    assert len(reader.pages) == 1
    assert (reader.pages[0].extract_text() or "").strip() == ""


def test_rotated_page_assembles_preserving_rotation_and_position():
    from transly_engine.pdf.fixtures import build_rotated_pdf

    directory = Path(tempfile.mkdtemp())
    pdf_path = build_rotated_pdf(directory / "rot.pdf")
    result = run_render_pages(
        pdf_path,
        directory / "out",
        translations={"pdf:page:0:line:0": "Translated."},
    )
    source = PdfReader(str(pdf_path))
    assembled = PdfReader(str(result.translated_pdf))
    assert source.pages[0].rotation == 90
    assert assembled.pages[0].rotation == 90
    assert assembled.pages[0].mediabox == source.pages[0].mediabox
    assert "Translated." in (assembled.pages[0].extract_text() or "")


def _build_word_pdf(path: Path, rotation: int, cropbox: tuple | None) -> Path:
    """A one-word PDF at content (200, 400), with an optional CropBox and rotation."""

    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(path), pagesize=(612, 792))
    c.setFont("Helvetica", 24)
    c.drawString(200, 400, "Hello")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    page = PdfReader(str(path)).pages[0]
    if cropbox is not None:
        page.cropbox.lower_left = cropbox[:2]
        page.cropbox.upper_right = cropbox[2:]
    if rotation:
        page.rotate(rotation)
    writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)
    return path


def _ink_bbox_upright(
    path: Path, scale: float = 2.0
) -> tuple[float, float, float, float]:
    """The page's ink bounding box in upright points, rendered by pdfium."""

    import numpy as np
    import pypdfium2 as pdfium

    document = pdfium.PdfDocument(str(path))
    try:
        bitmap = document[0].render(scale=scale)
        array = np.asarray(bitmap.to_pil().convert("L"))
    finally:
        document.close()
    ys, xs = np.where(array < 128)
    assert len(xs) > 0, "assembled page has no ink"
    return (
        float(xs.min()) / scale,
        float(ys.min()) / scale,
        float(xs.max()) / scale,
        float(ys.max()) / scale,
    )


@pytest.mark.parametrize(
    ("rotation", "cropbox"),
    [
        (0, None),
        (0, (100, 100, 512, 500)),
        (90, None),
        (180, None),
        (270, None),
        (90, (100, 100, 512, 500)),
    ],
    ids=["plain", "cropped", "rot90", "rot180", "rot270", "rot90+crop"],
)
def test_translated_ink_falls_inside_block_region(rotation, cropbox):
    directory = Path(tempfile.mkdtemp())
    pdf_path = _build_word_pdf(directory / "word.pdf", rotation, cropbox)
    result = run_render_pages(
        pdf_path,
        directory / "out",
        translations={"pdf:page:0:line:0": "World"},
    )
    page = result.pages[0]
    block = page.text_blocks[0]
    x0, y0, x1, y1 = block.bbox
    region = (
        x0 * page.upright_width,
        y0 * page.upright_height,
        x1 * page.upright_width,
        y1 * page.upright_height,
    )
    ink = _ink_bbox_upright(Path(result.translated_pdf))
    # The translated ink, backfilled onto the source block, stays inside the
    # block's upright region instead of spilling one block-height away (or a
    # column sideways for 90/270). A one-point tolerance absorbs antialiasing.
    assert ink[0] >= region[0] - 1.0
    assert ink[1] >= region[1] - 1.0
    assert ink[2] <= region[2] + 1.0
    assert ink[3] <= region[3] + 1.0
