"""End-to-end repair, typeset and export over the synthetic page."""

from __future__ import annotations

from pathlib import Path

import numpy as np
import pytest

from transly_engine.image.fixtures import configure_test_fixtures, synthesize_page
from transly_engine.image.pipeline import load_page, run_export, run_repair_image, run_typeset
from transly_engine.image.typeset import fit_and_layout
from transly_engine.image.errors import MissingModelError


@pytest.fixture(autouse=True)
def _reset_fixtures():
    configure_test_fixtures(None)
    yield
    configure_test_fixtures(None)


def _region(page, block):
    bx0, by0, bx1, by1 = block.bbox
    x0 = int(bx0 * page.width)
    y0 = int(by0 * page.height)
    x1 = int(bx1 * page.width)
    y1 = int(by1 * page.height)
    return (slice(y0, y1), slice(x0, x1))


def test_solid_page_uses_color_sampling_and_preserves_protected(tmp_path):
    page = synthesize_page("solid", tmp_path)
    original = load_page(page.image_path)
    result = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)

    strategies = {d.locator: d.strategy for d in result.decisions}
    assert strategies["image:v1:block:0"] == "color"
    assert strategies["image:v1:block:1"] == "color"
    assert strategies["image:v1:block:2"] == "color"

    clean = load_page(result.clean_plate_path)
    erasable = next(b for b in page.blocks if b.locator == "image:v1:block:0")
    untranslated = next(b for b in page.blocks if b.locator == "image:v1:block:3")
    keyword = next(b for b in page.blocks if b.locator == "image:v1:block:4")

    # The short flat block's text ink is erased to the flat background.
    assert np.all(clean[_region(page, erasable)] == 240)
    # The untranslated and keyword-blocked text survives verbatim.
    assert np.array_equal(clean[_region(page, untranslated)], original[_region(page, untranslated)])
    assert np.array_equal(clean[_region(page, keyword)], original[_region(page, keyword)])


def test_textured_page_routes_to_lama_with_synthetic_inpainter(tmp_path):
    page = synthesize_page("textured", tmp_path)
    result = run_repair_image(
        page,
        model_assets_root=tmp_path,
        output_dir=tmp_path,
        inpainter=lambda im, m: np.where(m[..., None], 128, im),
    )
    strategies = {d.locator: d.strategy for d in result.decisions if not d.protected}
    assert all(strategy == "lama" for strategy in strategies.values())
    assert strategies  # at least one textured block was routed to lama


def test_textured_page_without_weights_pauses(tmp_path):
    page = synthesize_page("textured", tmp_path)
    with pytest.raises(MissingModelError):
        run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)


def test_typeset_reports_qa_and_writes_rendered(tmp_path):
    page = synthesize_page("solid", tmp_path)
    repair = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)
    result = run_typeset(page, repair.clean_plate_path, font_dir=None, output_dir=tmp_path)

    codes = {issue.code for issue in result.issues}
    assert "OVERFLOW" in codes  # the long block does not fit at the minimum
    assert "VERTICAL_PUNCTUATION" in codes  # the vertical block carries punctuation
    assert result.rendered_path.is_file()


def test_missing_glyph_reaches_qa(tmp_path):
    from transly_engine.image.types import ImageBlock, PageInput

    page = synthesize_page("solid", tmp_path)
    repair = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)
    blocks = list(page.blocks) + [
        ImageBlock(
            locator="image:v1:block:9",
            source_text="缺字",
            translation="你好𠮷",
            polygon=((0.5, 0.1), (0.9, 0.1), (0.9, 0.3), (0.5, 0.3)),
            bbox=(0.5, 0.1, 0.9, 0.3),
            writing_mode="horizontal_ltr",
        )
    ]
    page = PageInput(page.image_path, page.width, page.height, tuple(blocks))
    result = run_typeset(page, repair.clean_plate_path, font_dir=None, output_dir=tmp_path)
    codes = {issue.code for issue in result.issues}
    assert "MISSING_GLYPH" in codes


def test_export_writes_png_webp_and_pdf(tmp_path):
    page = synthesize_page("solid", tmp_path)
    repair = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)
    typeset = run_typeset(page, repair.clean_plate_path, font_dir=None, output_dir=tmp_path)
    png = run_export(typeset.rendered_path, "png", tmp_path)
    webp = run_export(typeset.rendered_path, "webp", tmp_path)
    pdf = run_export(typeset.rendered_path, "pdf", tmp_path)
    for path in (png, webp, pdf):
        assert Path(path).is_file() and Path(path).stat().st_size > 0


def _blank_page(blocks, width, height, tmp_path):
    """A page whose clean plate is a flat blank image over the given blocks."""

    from transly_engine.image.types import PageInput
    from transly_engine.image.writers import write_png

    plate = np.full((height, width, 3), 240, dtype=np.uint8)
    plate_path = tmp_path / "blank-plate.png"
    write_png(plate, plate_path)
    return PageInput(plate_path, width, height, tuple(blocks)), plate_path


def _read_gray(path):
    from PIL import Image

    with Image.open(path) as opened:
        return np.array(opened.convert("L"), dtype=np.uint8)


def _vertical_block(locator, text, polygon, bbox):
    from transly_engine.image.types import ImageBlock

    return ImageBlock(
        locator=locator,
        source_text="src",
        translation=text,
        polygon=tuple(polygon),
        bbox=bbox,
        writing_mode="vertical_rl",
    )


def test_vertical_typeset_renders_each_glyph_once(tmp_path):
    """A vertical column draws one glyph per cell, never a duplicated line."""

    from transly_engine.image.fonts import SyntheticCjkFont

    block = _vertical_block(
        "v:v1:0",
        "一二三",
        ((0.25, 0.1), (0.5, 0.1), (0.5, 0.9), (0.25, 0.9)),
        (0.25, 0.1, 0.5, 0.9),
    )
    page, plate = _blank_page([block], 200, 300, tmp_path)
    font = SyntheticCjkFont()
    layout = fit_and_layout(
        block, font, region_width=50.0, region_height=240.0
    )
    # The region fits three glyphs in a single column at a readable size.
    assert layout.overflow is False
    assert len(layout.lines) == 1

    result = run_typeset(page, plate, font_dir=None, output_dir=tmp_path)
    ink = _read_gray(result.mask_path) > 0
    assert ink.any()  # rendered-pixel presence
    ys, xs = np.nonzero(ink)
    ink_width = int(xs.max()) - int(xs.min()) + 1
    ink_height = int(ys.max()) - int(ys.min()) + 1
    # One glyph per cell: the ink stays inside a single column (a duplicated
    # horizontal line pasted once per character would be ~3x wider, ~160 px).
    assert ink_width <= 60
    assert ink_height <= 240
    # The vertical block did not overflow.
    assert "OVERFLOW" not in {issue.code for issue in result.issues}


def test_vertical_overflow_is_flagged_from_real_ink(tmp_path):
    """A column that cannot fit its glyphs in the region flags OVERFLOW."""

    # A very narrow, short region: every column holds few glyphs, so the three
    # characters span several columns and the ink spills past the region width.
    block = _vertical_block(
        "v:v1:0",
        "这是一段很长的竖直译文",
        ((0.1, 0.1), (0.3, 0.1), (0.3, 0.4), (0.1, 0.4)),
        (0.1, 0.1, 0.3, 0.4),
    )
    page, plate = _blank_page([block], 200, 300, tmp_path)
    result = run_typeset(page, plate, font_dir=None, output_dir=tmp_path)
    codes = {issue.code for issue in result.issues}
    assert "OVERFLOW" in codes


def test_typeset_requires_a_real_font_in_production(tmp_path):
    from transly_engine.image.errors import FontError

    page = synthesize_page("solid", tmp_path)
    repair = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)
    with pytest.raises(FontError):
        run_typeset(
            page,
            repair.clean_plate_path,
            font_dir=None,
            output_dir=tmp_path,
            require_real=True,
        )


def test_typeset_writes_uncropped_glyph_mask(tmp_path):
    page = synthesize_page("solid", tmp_path)
    repair = run_repair_image(page, model_assets_root=tmp_path, output_dir=tmp_path)
    result = run_typeset(page, repair.clean_plate_path, font_dir=None, output_dir=tmp_path)
    assert result.mask_path.is_file() and result.mask_path.stat().st_size > 0
    ink = _read_gray(result.mask_path) > 0
    assert ink.any()
