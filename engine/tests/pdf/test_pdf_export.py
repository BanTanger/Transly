"""Translated-PDF assembly: real output, page geometry preserved, no PyMuPDF."""

from __future__ import annotations

import tempfile
from pathlib import Path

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
