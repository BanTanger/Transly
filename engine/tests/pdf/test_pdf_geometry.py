"""Upright geometry: CropBox, rotation and normalization."""

from __future__ import annotations

import pytest

from transly_engine.pdf import (
    normalize_rect,
    rotate_to_upright,
    upright_dimensions,
    upright_to_source,
)


def test_upright_dimensions_are_identity_for_no_rotation():
    assert upright_dimensions((0, 0, 612, 792), 0) == (612, 792)


def test_upright_dimensions_swap_for_quarter_turns():
    assert upright_dimensions((0, 0, 612, 792), 90) == (792, 612)
    assert upright_dimensions((0, 0, 612, 792), 270) == (792, 612)


def test_upright_dimensions_keep_axes_for_half_turn():
    assert upright_dimensions((0, 0, 612, 792), 180) == (612, 792)


def test_cropbox_offset_changes_dimensions():
    assert upright_dimensions((10, 20, 310, 420), 0) == (300, 400)


def test_normalize_rect_is_dpi_independent():
    # The same logical point normalized against two different render scales.
    assert normalize_rect(72, 72, 180, 120, 612, 792) == pytest.approx(
        (72 / 612, 72 / 792, 180 / 612, 120 / 792)
    )
    assert normalize_rect(144, 144, 360, 240, 1224, 1584) == pytest.approx(
        (144 / 1224, 144 / 1584, 360 / 1224, 240 / 1584)
    )


def test_rotate_to_upright_identity_maps_bottom_left_to_top_left():
    cropbox = (0, 0, 612, 792)
    # PDF point (72, 720) is near the top-left in upright space (y flipped).
    x, y = rotate_to_upright((72, 720), cropbox, 0)
    assert x == 72
    assert y == 792 - 720


def test_rotate_to_upright_quarter_turn_moves_corner():
    cropbox = (0, 0, 612, 792)
    # A 90° clockwise turn transposes the axes: content (72, 720) lands at
    # upright (720, 72). pdfium renders this word near x 715-739, so the
    # reflected value (72, 72) would draw the translation on the opposite side.
    x, y = rotate_to_upright((72, 720), cropbox, 90)
    assert x == 720
    assert y == 72


def test_rotate_to_upright_three_quarter_turn_reflects_both_axes():
    cropbox = (0, 0, 612, 792)
    # 270° clockwise (90° counter-clockwise) reflects both axes: content
    # (72, 720) lands at upright (crop_h - 720, crop_w - 72) = (72, 540).
    x, y = rotate_to_upright((72, 720), cropbox, 270)
    assert x == 792 - 720
    assert y == 612 - 72


def test_round_trip_upright_to_source_is_inverse():
    cropbox = (0, 0, 612, 792)
    for rotation in (0, 90, 180, 270):
        point = (100.0, 200.0)
        upright = rotate_to_upright(point, cropbox, rotation)
        back = upright_to_source(upright, cropbox, rotation)
        assert back == pytest.approx((point[0] - 0, point[1] - 0), abs=1e-9)


def test_unsupported_rotation_is_rejected():
    with pytest.raises(ValueError):
        rotate_to_upright((0, 0), (0, 0, 612, 792), 45)


def _build_rotated_pdf(path, rotation: int, x: float, y: float) -> None:
    """One-word PDF at content ``(x, y)``, rotated ``rotation`` degrees."""

    from reportlab.pdfgen import canvas

    c = canvas.Canvas(str(path), pagesize=(612, 792))
    c.setFont("Helvetica", 24)
    c.drawString(x, y, "Ink")
    c.showPage()
    c.save()
    from pypdf import PdfReader, PdfWriter

    writer = PdfWriter()
    page = PdfReader(str(path)).pages[0]
    page.rotate(rotation)
    writer.add_page(page)
    with path.open("wb") as stream:
        writer.write(stream)


def _ink_centroid_points(path) -> tuple[float, float]:
    """The rendered ink centroid in upright PDF points, from pdfium."""

    import numpy as np
    import pypdfium2 as pdfium

    document = pdfium.PdfDocument(str(path))
    try:
        bitmap = document[0].render(scale=2.0)
        array = np.asarray(bitmap.to_pil().convert("L"))
    finally:
        document.close()
    ys, xs = np.where(array < 128)
    return float(xs.mean()) / 2.0, float(ys.mean()) / 2.0


@pytest.mark.parametrize("rotation", [90, 270])
def test_rotate_to_upright_matches_rendered_ink(tmp_path, rotation):
    # The word "Ink" is drawn at content (72, 720). Its rendered ink centroid,
    # mapped back to content space through upright_to_source, must land at the
    # draw position on the same side the pdfium renderer placed it — never the
    # reflected opposite side.
    path = tmp_path / f"rot-{rotation}.pdf"
    _build_rotated_pdf(path, rotation, 72, 720)
    ink_x, ink_y = _ink_centroid_points(path)
    cropbox = (0, 0, 612, 792)
    back_x, back_y = upright_to_source((ink_x, ink_y), cropbox, rotation)
    # Glyph ascent/descent keeps the centroid within ~40pt of the baseline pen.
    assert back_x == pytest.approx(72, abs=40)
    assert back_y == pytest.approx(720, abs=40)
