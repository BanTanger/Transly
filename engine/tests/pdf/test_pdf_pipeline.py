"""End-to-end render_pages on the deterministic fixtures."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.pdf import MissingModelError, run_render_pages
from transly_engine.pdf import render as render_module
from transly_engine.pdf.fixtures import (
    build_born_digital_pdf,
    build_cross_page_pdf,
    build_cropped_pdf,
    build_malformed_pdf,
    build_mixed_pdf,
    build_rotated_pdf,
    build_scanned_pdf,
    build_shifted_mediabox_pdf,
    write_ocr_fixture,
)


@pytest.fixture()
def fixtures_dir(tmp_path: Path) -> Path:
    directory = tmp_path / "fixtures"
    directory.mkdir(parents=True, exist_ok=True)
    return directory


def _render(pdf_path: Path, output_dir: Path, **kwargs):
    return run_render_pages(pdf_path, output_dir, **kwargs)


def _ocr(pdf_path: Path, output_dir: Path, **kwargs):
    """Render with the deterministic OCR detector seam enabled."""

    fixture = write_ocr_fixture(output_dir)
    return run_render_pages(
        pdf_path, output_dir, ocr_fixture=fixture, **kwargs
    )


def test_born_digital_scanned_mixed_classification(fixtures_dir: Path):
    born = _render(build_born_digital_pdf(fixtures_dir / "born.pdf"), fixtures_dir / "born-out")
    scanned = _ocr(build_scanned_pdf(fixtures_dir / "scan.pdf"), fixtures_dir / "scan-out")
    mixed = _ocr(build_mixed_pdf(fixtures_dir / "mixed.pdf"), fixtures_dir / "mixed-out")

    assert born.pages[0].page_class == "born_digital"
    assert not born.pages[0].needs_ocr
    assert len(born.pages[0].text_blocks) >= 1

    assert scanned.pages[0].page_class == "scanned"
    assert scanned.pages[0].needs_ocr
    # OCR text blocks replace the empty text layer, never an empty success.
    assert len(scanned.pages[0].text_blocks) == 2
    assert all(
        block.locator.startswith("pdf:page:0:ocr:") for block in scanned.pages[0].text_blocks
    )

    assert mixed.pages[0].page_class == "mixed"
    assert mixed.pages[0].needs_ocr
    # The born-digital caption line plus the two OCR blocks.
    assert len(mixed.pages[0].text_blocks) == 3


def test_scanned_page_without_weights_pauses(fixtures_dir: Path):
    pdf_path = build_scanned_pdf(fixtures_dir / "scan.pdf")
    with pytest.raises(MissingModelError):
        _render(pdf_path, fixtures_dir / "no-weights-out")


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
    # Two runs must agree on every normalized coordinate: they derive from PDF
    # points, so a render scale change moves pixels but never a stored bbox.
    first = run_render_pages(pdf_path, fixtures_dir / "first").pages[0].text_blocks
    second = run_render_pages(pdf_path, fixtures_dir / "second").pages[0].text_blocks
    assert [block.bbox for block in first] == [block.bbox for block in second]
    # The first line sits at the known PDF point (72, 720) on the 612x792 page.
    x0, y0, x1, y1 = first[0].bbox
    assert x0 == pytest.approx(72 / 612, abs=0.02)
    assert y1 == pytest.approx((792 - 720) / 792, abs=0.06)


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


def test_extraction_failure_is_isolated_per_page(monkeypatch, fixtures_dir: Path):
    pdf_path = build_cross_page_pdf(fixtures_dir / "cross.pdf")

    from transly_engine.pdf import pipeline as pipeline_module
    from transly_engine.pdf import UnsupportedPdfError

    real_extract = pipeline_module.extract_page

    def failing_extract(path, page_index, mediabox, cropbox, rotation):
        if page_index == 1:
            raise UnsupportedPdfError("page 1 text layer is corrupt")
        return real_extract(path, page_index, mediabox, cropbox, rotation)

    monkeypatch.setattr(pipeline_module, "extract_page", failing_extract)
    result = _render(pdf_path, fixtures_dir / "extract-bad-out")
    assert result.pages[1].needs_ocr
    assert result.pages[1].text_blocks == ()
    assert any(warning.code == "ASSET_MISSING" for warning in result.warnings)
    assert result.segments
    assert all(block.page_index == 0 for segment in result.segments for block in segment.blocks)


def test_geometry_failure_is_isolated_per_page(monkeypatch, fixtures_dir: Path):
    pdf_path = build_cross_page_pdf(fixtures_dir / "cross.pdf")

    from transly_engine.pdf import pipeline as pipeline_module
    from transly_engine.pdf import UnsupportedPdfError

    real_geometry = pipeline_module.read_geometry

    def failing_geometry(path, page_index):
        if page_index == 1:
            raise UnsupportedPdfError("page 1 cropbox is corrupt")
        return real_geometry(path, page_index)

    monkeypatch.setattr(pipeline_module, "read_geometry", failing_geometry)
    result = _render(pdf_path, fixtures_dir / "geometry-bad-out")
    assert result.pages[1].needs_ocr
    assert result.pages[1].text_blocks == ()
    assert any(warning.code == "ASSET_MISSING" for warning in result.warnings)
    assert result.segments
    assert all(block.page_index == 0 for segment in result.segments for block in segment.blocks)


def test_malformed_page_is_isolated(fixtures_dir: Path):
    pdf_path = build_malformed_pdf(fixtures_dir / "malformed.pdf")
    result = _render(pdf_path, fixtures_dir / "malformed-out")
    # Page 0 is a normal born-digital page and keeps its segment; page 1's
    # malformed /MediaBox revokes only its own extraction.
    assert len(result.pages) == 2
    assert result.pages[0].page_class == "born_digital"
    assert result.pages[0].text_blocks
    assert result.pages[1].needs_ocr
    assert result.pages[1].text_blocks == ()
    assert any(warning.code == "ASSET_MISSING" for warning in result.warnings)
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


def test_scanned_page_assembles_a_translated_pdf(fixtures_dir: Path):
    pdf_path = build_scanned_pdf(fixtures_dir / "scan.pdf")
    result = _ocr(
        pdf_path,
        fixtures_dir / "scan-translated-out",
        translations={
            "pdf:page:0:ocr:0": "Scanned one.",
            "pdf:page:0:ocr:1": "Scanned two.",
        },
    )
    assert result.translated_pdf is not None
    assert Path(result.translated_pdf).is_file()
    assert Path(result.translated_pdf).stat().st_size > 0


def _cropped_ink_centroid(pdf_path: Path) -> tuple[float, float]:
    """The rendered ink centroid in CropBox-relative upright points."""

    import numpy as np
    import pypdfium2 as pdfium

    document = pdfium.PdfDocument(str(pdf_path))
    try:
        bitmap = document[0].render(scale=2.0)
        array = np.asarray(bitmap.to_pil().convert("L"))
    finally:
        document.close()
    ys, xs = np.where(array < 128)
    return float(xs.mean()) / 2.0, float(ys.mean()) / 2.0


def test_cropped_page_normalizes_against_cropbox(fixtures_dir: Path):
    pdf_path = build_cropped_pdf(fixtures_dir / "crop.pdf")
    result = _render(pdf_path, fixtures_dir / "crop-out")
    page = result.pages[0]
    assert page.upright_width == 412
    assert page.upright_height == 400
    block = page.text_blocks[0]
    x0, y0, x1, y1 = block.bbox
    # The stored position must agree with the rendered ink on the CropBox
    # canvas, never the MediaBox (which would shift the text by the CropBox
    # origin and dilute it over 612 x 792). The CropBox is asymmetric, so an
    # incorrect ``page.height - cropbox_y1`` top edge would shift y by 192pt.
    ink_x, ink_y = _cropped_ink_centroid(pdf_path)
    assert (x0 + x1) / 2 == pytest.approx(ink_x / page.upright_width, abs=0.06)
    assert (y0 + y1) / 2 == pytest.approx(ink_y / page.upright_height, abs=0.06)


@pytest.mark.parametrize("rotation", [0, 90, 180, 270])
@pytest.mark.parametrize("cropbox", [None, (100, 100, 512, 500)], ids=["full", "crop"])
def test_shifted_mediabox_matches_rendered_ink(fixtures_dir: Path, rotation, cropbox):
    # A non-zero MediaBox origin must cancel out of every stored bbox, never
    # re-add as a raw offset. "full" keeps CropBox = MediaBox; "crop" nests the
    # CropBox inside the shifted MediaBox, the case that was 28-32pt off.
    pdf_path = build_shifted_mediabox_pdf(
        fixtures_dir / f"shift-{rotation}-{cropbox is None}.pdf",
        rotation=rotation,
        cropbox=cropbox,
    )
    result = _render(
        pdf_path, fixtures_dir / f"shift-{rotation}-{cropbox is None}-out"
    )
    page = result.pages[0]
    block = page.text_blocks[0]
    x0, y0, x1, y1 = block.bbox
    ink_x, ink_y = _cropped_ink_centroid(pdf_path)
    # The stored centroid must land on the rendered ink within ~2 PDF points.
    assert (x0 + x1) / 2 * page.upright_width == pytest.approx(ink_x, abs=2.0)
    assert (y0 + y1) / 2 * page.upright_height == pytest.approx(ink_y, abs=2.0)


def test_render_pages_reports_page_progress(fixtures_dir: Path):
    pdf_path = build_cross_page_pdf(fixtures_dir / "cross.pdf")
    seen: list[tuple[int, int]] = []
    run_render_pages(
        pdf_path,
        fixtures_dir / "cross-out",
        progress=lambda completed, total: seen.append((completed, total)),
    )
    assert seen == [(0, 2), (1, 2), (2, 2)]
