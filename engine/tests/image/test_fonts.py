"""Font resolution and the license record."""

from __future__ import annotations

from pathlib import Path

from transly_engine.image.fonts import (
    SyntheticCjkFont,
    font_license_record,
    resolve_font,
)

FONT_DIR = Path(__file__).resolve().parents[3] / "assets" / "fonts"


def test_font_license_record_reads_the_ofl_text():
    record = font_license_record(FONT_DIR)
    assert record is not None
    assert "SIL OPEN FONT LICENSE" in record
    assert "OFL-1.1" in record or "Version 1.1" in record


def test_license_record_is_none_when_dir_is_missing():
    assert font_license_record(None) is None


def test_resolve_font_returns_synthetic_font_without_a_bundle():
    font = resolve_font(None)
    assert isinstance(font, SyntheticCjkFont)


def test_resolve_font_requires_a_real_font_in_production():
    from transly_engine.image.errors import FontError

    try:
        resolve_font(Path("/nonexistent-fonts"), require_real=True)
    except FontError:
        return
    raise AssertionError("a missing bundled font must be a FontError")


def test_synthetic_font_metrics_are_deterministic():
    font = SyntheticCjkFont()
    assert font.has_glyph("中")
    assert font.glyph_advance("中", 20) == 20.0
    assert font.glyph_advance("a", 20) == 10.0
    assert font.line_height(20) == 24.0
