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
    build_shifted_mediabox_pdf,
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


def _build_sideways_pdf(path: Path, rotation: int) -> Path:
    """A page whose text is authored sideways, so it reads upright after /Rotate.

    The content stream rotates the run ``rotation`` degrees and the page carries
    the same ``/Rotate``, so pdfium renders it upright (horizontal) while the
    content-space run stays vertical — the realistic scan case that the overlay
    must follow.
    """

    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(path), pagesize=(612, 792))
    c.setFont("Helvetica", 24)
    c.saveState()
    c.translate(200, 400)
    c.rotate(rotation)
    c.drawString(0, 0, "Sideways text.")
    c.restoreState()
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    page = PdfReader(str(path)).pages[0]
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


def _ink_centroid(path: Path) -> tuple[float, float]:
    """The rendered ink centroid in upright PDF points."""

    ink = _ink_bbox_upright(path)
    return ((ink[0] + ink[2]) / 2, (ink[1] + ink[3]) / 2)


@pytest.mark.parametrize(
    ("rotation", "cropbox"),
    [
        (180, (100, 100, 512, 500)),
        (270, (100, 100, 512, 500)),
        (90, (50, 50, 600, 750)),
    ],
    ids=["rot180+crop", "rot270+crop", "rot90+off-center-crop"],
)
def test_rotated_off_center_cropbox_matches_rendered_ink(rotation, cropbox):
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
    stored = (
        x0 * page.upright_width,
        y0 * page.upright_height,
        x1 * page.upright_width,
        y1 * page.upright_height,
    )
    stored_centroid = ((stored[0] + stored[2]) / 2, (stored[1] + stored[3]) / 2)
    source_ink = _ink_centroid(pdf_path)
    overlay_ink = _ink_centroid(Path(result.translated_pdf))
    # The stored block and the backfilled translation must sit on the rendered
    # source ink: an off-center CropBox on a rotated page would otherwise land
    # them a full page dimension away (37-197pt in the three failing probes).
    # Glyph metrics and antialiasing keep each centroid within a few points of
    # the rendered ink, so an 8pt tolerance separates correct from regressed.
    assert stored_centroid == pytest.approx(source_ink, abs=8.0)
    assert overlay_ink == pytest.approx(source_ink, abs=8.0)


@pytest.mark.parametrize("rotation", [0, 90, 180, 270])
@pytest.mark.parametrize("cropbox", [None, (100, 100, 512, 500)], ids=["full", "crop"])
def test_shifted_mediabox_stored_and_overlay_match_rendered_ink(rotation, cropbox):
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_shifted_mediabox_pdf(
        directory / "word.pdf", rotation=rotation, cropbox=cropbox
    )
    result = run_render_pages(
        pdf_path,
        directory / "out",
        translations={"pdf:page:0:line:0": "World"},
    )
    page = result.pages[0]
    block = page.text_blocks[0]
    x0, y0, x1, y1 = block.bbox
    stored_centroid = (
        (x0 + x1) / 2 * page.upright_width,
        (y0 + y1) / 2 * page.upright_height,
    )
    source_ink = _ink_centroid(pdf_path)
    overlay_ink = _ink_centroid(Path(result.translated_pdf))
    # A non-zero MediaBox origin must cancel out of both the stored block and
    # the backfilled translation: the head re-added the raw origin and shifted
    # both 28-32pt. Glyph metrics keep each centroid within ~2pt of the ink.
    assert stored_centroid == pytest.approx(source_ink, abs=2.5)
    assert overlay_ink == pytest.approx(source_ink, abs=2.5)


@pytest.mark.parametrize("rotation", [90, 270], ids=["rot90", "rot270"])
def test_sideways_authored_page_draws_overlay_along_source_run(rotation):
    directory = Path(tempfile.mkdtemp())
    pdf_path = _build_sideways_pdf(directory / "sideways.pdf", rotation)
    result = run_render_pages(
        pdf_path,
        directory / "out",
        translations={"pdf:page:0:line:0": "World"},
    )
    # The page renders upright (horizontal), but the run is authored sideways.
    assert result.pages[0].text_blocks[0].writing_mode == "horizontal_ltr"
    # The overlay PDF is written in content space before /Rotate. Drawn along
    # the source's vertical content run, its ink is taller than wide; the old
    # code drew it horizontally, which /Rotate then turned perpendicular to the
    # horizontal source.
    overlay = _ink_bbox_upright(directory / "out" / "overlay-0000.pdf")
    width = overlay[2] - overlay[0]
    height = overlay[3] - overlay[1]
    assert height > width
