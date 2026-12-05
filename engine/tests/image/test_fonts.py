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


def test_synthetic_font_covers_the_fixture_characters():
    font = SyntheticCjkFont()
    for char in "你好这是很长的一段译文用来验证溢出与诊断一二三":
        assert font.has_glyph(char), f"synthetic font must cover {char!r}"


SONGTI_TTC = Path("/System/Library/Fonts/Supplemental/Songti.ttc")


def test_truetype_has_glyph_covers_space_and_later_faces():
    from transly_engine.image.fonts import TruetypeFont

    if not SONGTI_TTC.is_file():
        import pytest

        pytest.skip("system Songti.ttc not present")
    font = TruetypeFont(SONGTI_TTC)
    # Whitespace is a valid glyph with no ink; the first TTC face only covers
    # Simplified Chinese, so 語 (traditional) must be found in a later face.
    assert font.has_glyph(" ")
    assert font.has_glyph("語")
    assert font.has_glyph("你")


def test_bundled_font_dir_requires_a_font_binary(tmp_path, monkeypatch):
    from transly_engine.image.fonts import bundled_font_dir

    # The source tree assets/fonts holds only the license + manifest, no binary,
    # so no bundled font directory resolves there.
    font_dir = tmp_path / "fonts"
    font_dir.mkdir()
    monkeypatch.delenv("TRANSLY_FONT_DIR", raising=False)
    # Without a binary the directory must not be reported.
    assert bundled_font_dir() is None
    (font_dir / "NotoSansCJK.ttf").write_bytes(b"placeholder")
    monkeypatch.setenv("TRANSLY_FONT_DIR", str(font_dir))
    assert bundled_font_dir() == font_dir
