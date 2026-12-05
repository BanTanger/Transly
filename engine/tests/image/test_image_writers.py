"""PNG/WebP/PDF writers produce real, readable files."""

from __future__ import annotations

import numpy as np

from transly_engine.image.writers import write_pdf, write_png, write_webp


def _page():
    return np.full((32, 32, 3), 240, dtype=np.uint8)


def test_write_png_produces_readable_image(tmp_path):
    path = write_png(_page(), tmp_path / "out.png")
    assert path.is_file() and path.stat().st_size > 0
    from PIL import Image

    with Image.open(path) as image:
        assert image.size == (32, 32)


def test_write_webp_produces_readable_image(tmp_path):
    path = write_webp(_page(), tmp_path / "out.webp")
    assert path.is_file() and path.stat().st_size > 0
    from PIL import Image

    with Image.open(path) as image:
        assert image.size == (32, 32)


def test_write_pdf_produces_readable_document(tmp_path):
    path = write_pdf([_page()], tmp_path / "out.pdf")
    assert path.is_file() and path.stat().st_size > 0
    assert path.read_bytes()[:5] == b"%PDF-"
