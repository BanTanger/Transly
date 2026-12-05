"""Locatable QA diagnostics."""

from __future__ import annotations

from transly_engine.image.fonts import SyntheticCjkFont
from transly_engine.image.qa import (
    has_vertical_punctuation,
    is_long_text,
    collect_issues,
)
from transly_engine.image.types import ImageBlock
from transly_engine.image.typeset import fit_and_layout


def _block(source, translation, writing_mode="horizontal_ltr"):
    return ImageBlock(
        locator="t:v1:0",
        source_text=source,
        translation=translation,
        polygon=((0.0, 0.0), (0.5, 0.0), (0.5, 0.5), (0.0, 0.5)),
        bbox=(0.0, 0.0, 0.5, 0.5),
        writing_mode=writing_mode,
    )


def test_missing_glyph_is_located():
    font = SyntheticCjkFont()
    block = _block("src", "你好𠮷")  # U+20BB7 is outside the synthetic coverage
    layout = fit_and_layout(block, font, region_width=80.0, region_height=40.0)
    issues = collect_issues(block, layout)
    codes = {issue.code for issue in issues}
    assert "MISSING_GLYPH" in codes
    issue = next(i for i in issues if i.code == "MISSING_GLYPH")
    assert issue.locator == "t:v1:0"


def test_long_text_is_located():
    block = _block("短い", "这是一个非常非常长的译文" * 4)
    assert is_long_text(block) is True
    font = SyntheticCjkFont()
    layout = fit_and_layout(block, font, region_width=200.0, region_height=60.0)
    codes = {issue.code for issue in collect_issues(block, layout)}
    assert "LONG_TEXT" in codes


def test_vertical_punctuation_is_located():
    block = _block("縦書き", "你好、世界。", writing_mode="vertical_rl")
    assert has_vertical_punctuation(block.translation) is True
    font = SyntheticCjkFont()
    layout = fit_and_layout(block, font, region_width=60.0, region_height=60.0)
    codes = {issue.code for issue in collect_issues(block, layout)}
    assert "VERTICAL_PUNCTUATION" in codes


def test_overflow_is_located():
    font = SyntheticCjkFont()
    block = _block("src", "这" * 100)
    layout = fit_and_layout(block, font, region_width=30.0, region_height=30.0)
    issues = collect_issues(block, layout)
    codes = {issue.code for issue in issues}
    assert "OVERFLOW" in codes
