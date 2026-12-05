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
)

_LINE_0 = "pdf:page:0:line:0"


def test_assembled_pdf_is_a_real_readable_pdf():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_born_digital_pdf(directory / "born.pdf")
    result = run_render_pages(
        pdf_path, directory / "out", translations={_LINE_0: "Translated hello."}
    )
    reader = PdfReader(str(result.translated_pdf))
    assert len(reader.pages) == 1
    assert "Translated hello." in (reader.pages[0].extract_text() or "")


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
    result = run_render_pages(
        pdf_path, directory / "out", translations={_LINE_0: "Translated caption."}
    )
    reader = PdfReader(str(result.translated_pdf))
    assert len(reader.pages) == 1
    assert reader.pages[0].images


def test_scanned_page_is_copied_unchanged():
    directory = Path(tempfile.mkdtemp())
    pdf_path = build_scanned_pdf(directory / "scan.pdf")
    result = run_render_pages(pdf_path, directory / "out")
    translated = run_assemble_pdf(pdf_path, result.pages, {}, directory / "assembled")
    reader = PdfReader(str(translated))
    assert len(reader.pages) == 1
    assert (reader.pages[0].extract_text() or "").strip() == ""
