"""CJK typesetting: kinsoku, vertical layout and font fitting."""

from __future__ import annotations

from transly_engine.image.fonts import SyntheticCjkFont
from transly_engine.image.typeset import (
    KINSOKU_LINE_END,
    KINSOKU_LINE_START,
    fit_and_layout,
    layout_block,
    wrap_horizontal,
    wrap_vertical,
)


def _block(text, writing_mode="horizontal_ltr"):
    from transly_engine.image.types import ImageBlock

    return ImageBlock(
        locator="t:v1:0",
        source_text="src",
        translation=text,
        polygon=((0.0, 0.0), (0.5, 0.0), (0.5, 0.5), (0.0, 0.5)),
        bbox=(0.0, 0.0, 0.5, 0.5),
        writing_mode=writing_mode,
    )


def test_kinsoku_keeps_closer_off_line_start():
    font = SyntheticCjkFont()
    # Force a narrow width so wrapping puts the closer at a boundary.
    text = "你好世界、再見"
    lines = wrap_horizontal(text, font, 10, 20.0)
    for line in lines:
        assert line[0] not in KINSOKU_LINE_START


def test_kinsoku_keeps_opener_off_line_end():
    font = SyntheticCjkFont()
    text = "你好（世界"
    lines = wrap_horizontal(text, font, 10, 20.0)
    for line in lines[:-1]:
        assert line[-1] not in KINSOKU_LINE_END


def test_wrap_horizontal_never_loses_characters():
    font = SyntheticCjkFont()
    text = "这是很长的一段译文用来验证换行不会丢字。"
    lines = wrap_horizontal(text, font, 12, 30.0)
    assert "".join(lines) == text


def test_wrap_vertical_never_loses_characters():
    font = SyntheticCjkFont()
    text = "縦書きの日本語テキストです。"
    columns = wrap_vertical(text, font, 12, 40.0)
    assert "".join(columns) == text
    assert len(columns) > 1  # the text spans more than one column


def test_fit_and_layout_flags_overflow_when_text_cannot_fit():
    font = SyntheticCjkFont()
    long_text = "这" * 100
    layout = fit_and_layout(
        _block(long_text),
        font,
        region_width=30.0,
        region_height=30.0,
    )
    assert layout.overflow is True


def test_fit_and_layout_fits_short_text_without_overflow():
    font = SyntheticCjkFont()
    layout = fit_and_layout(
        _block("你好"),
        font,
        region_width=80.0,
        region_height=40.0,
    )
    assert layout.overflow is False
    assert layout.font_size >= 4


def test_layout_block_never_shrinks_below_minimum():
    font = SyntheticCjkFont()
    layout = layout_block(
        _block("这" * 50),
        font,
        region_width=20.0,
        region_height=20.0,
        min_font_size=4,
        max_font_size=12,
    )
    assert layout.font_size == 4
    assert layout.overflow is True
