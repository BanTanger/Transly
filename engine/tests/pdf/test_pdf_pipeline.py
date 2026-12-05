"""End-to-end render_pages on the deterministic fixtures."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.pdf import run_render_pages
from transly_engine.pdf import render as render_module
from transly_engine.pdf.fixtures import (
    build_born_digital_pdf,
    build_cross_page_pdf,
    build_mixed_pdf,
    build_rotated_pdf,
    build_scanned_pdf,
)


@pytest.fixture()
def fixtures_dir(tmp_path: Path) -> Path:
    directory = tmp_path / "fixtures"
    directory.mkdir(parents=True, exist_ok=True)
    return directory


def _render(pdf_path: Path, output_dir: Path, **kwargs):
    return run_render_pages(pdf_path, output_dir, **kwargs)


def test_born_digital_scanned_mixed_classification(fixtures_dir: Path):
    born = _render(build_born_digital_pdf(fixtures_dir / "born.pdf"), fixtures_dir / "born-out")
    scanned = _render(
        build_scanned_pdf(fixtures_dir / "scan.pdf"), fixtures_dir / "scan-out"
    )
    mixed = _render(build_mixed_pdf(fixtures_dir / "mixed.pdf"), fixtures_dir / "mixed-out")

    assert born.pages[0].page_class == "born_digital"
    assert not born.pages[0].needs_ocr
    assert len(born.pages[0].text_blocks) >= 1

    assert scanned.pages[0].page_class == "scanned"
    assert scanned.pages[0].needs_ocr
    assert scanned.pages[0].text_blocks == ()

    assert mixed.pages[0].page_class == "mixed"
    assert mixed.pages[0].needs_ocr
    assert len(mixed.pages[0].text_blocks) >= 1


def test_rotation_swaps_upright_dimensions(fixtures_dir: Path):
    result = _render(build_rotated_pdf(fixtures_dir / "rot.pdf"), fixtures_dir / "rot-out")
    page = result.pages[0]
    assert page.rotation == 90
    assert page.upright_width == 792
    assert page.upright_height == 612
    assert page.text_blocks
    for block in page.text_blocks:
        assert block.writing_mode == "vertical_rl"
        x0, y0, x1, y1 = block.bbox
        assert 0 <= x0 < x1 <= 1
        assert 0 <= y0 < y1 <= 1


def test_render_scale_changes_pixels_not_normalized_coords(fixtures_dir: Path):
    pdf_path = build_born_digital_pdf(fixtures_dir / "born.pdf")
    low = render_module.render_page(pdf_path, 0, fixtures_dir / "low", scale=1.0)
    high = render_module.render_page(pdf_path, 0, fixtures_dir / "high", scale=3.0)
    from PIL import Image

    low_size = Image.open(low).size
    high_size = Image.open(high).size
    assert high_size[0] > low_size[0]
    assert high_size[1] > low_size[1]
    # The normalized coordinates come from PDF points and never change with DPI.
    result = run_render_pages(pdf_path, fixtures_dir / "coords")
    for block in result.pages[0].text_blocks:
        x0, y0, x1, y1 = block.bbox
        assert 0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1


def test_cross_page_sentence_is_one_segment(fixtures_dir: Path):
    result = _render(
        build_cross_page_pdf(fixtures_dir / "cross.pdf"), fixtures_dir / "cross-out"
    )
    assert len(result.pages) == 2
    assert len(result.segments) == 1
    segment = result.segments[0]
    assert segment.source_text == "This is a sentence that spans across the two pages."
    assert len(segment.blocks) == 2
    assert {block.page_index for block in segment.blocks} == {0, 1}


def test_bad_page_is_isolated(monkeypatch, fixtures_dir: Path):
    pdf_path = build_cross_page_pdf(fixtures_dir / "cross.pdf")
    real_render = render_module.render_page

    def failing_render(path, page_index, output_dir, **kwargs):
        if page_index == 1:
            from transly_engine.pdf import UnsupportedPdfError

            raise UnsupportedPdfError("page 1 is corrupt")
        return real_render(path, page_index, output_dir, **kwargs)

    from transly_engine.pdf import pipeline as pipeline_module

    monkeypatch.setattr(pipeline_module, "render_page", failing_render)
    result = _render(pdf_path, fixtures_dir / "bad-out")
    assert result.pages[1].needs_ocr
    assert result.pages[1].text_blocks == ()
    assert any(warning.code == "ASSET_MISSING" for warning in result.warnings)
    # The good page's segment survives.
    assert result.segments
    assert all(block.page_index == 0 for segment in result.segments for block in segment.blocks)


def test_translated_pdf_is_assembled(fixtures_dir: Path):
    pdf_path = build_born_digital_pdf(fixtures_dir / "born.pdf")
    result = _render(
        pdf_path,
        fixtures_dir / "translated-out",
        translations={"pdf:page:0:line:0": "Translated hello."},
    )
    assert result.translated_pdf is not None
    assert Path(result.translated_pdf).is_file()
    assert Path(result.translated_pdf).stat().st_size > 0
