"""Right-to-left comic reading order and manual-order preservation."""

from __future__ import annotations

from transly_engine.ocr.ordering import order_comic_blocks
from transly_engine.ocr.types import OcrBlock


def block(
    text: str,
    bbox: tuple[float, float, float, float],
    *,
    panel: int = 0,
    bubble: int = 0,
    writing_mode: str = "vertical_rl",
    order_source: str = "rtl_sort",
    ordinal: int = 0,
) -> OcrBlock:
    return OcrBlock(
        source_text=text,
        polygon=((bbox[0], bbox[1]), (bbox[2], bbox[1]), (bbox[2], bbox[3]), (bbox[0], bbox[3])),
        bbox=bbox,
        writing_mode=writing_mode,
        confidence=0.9,
        locator=f"comic.v1:comic:page:0:panel:{panel}:bubble:{bubble}:line:0",
        ordinal=ordinal,
        order_source=order_source,
        container_path=(0, panel, bubble, 0),
        page_index=0,
    )


def test_panels_run_right_to_left():
    right = block("右", (0.8, 0.1, 0.9, 0.9), panel=0)
    left = block("左", (0.1, 0.1, 0.2, 0.9), panel=1)
    result = order_comic_blocks([left, right])
    assert [b.source_text for b in result.blocks] == ["右", "左"]


def test_bubbles_run_top_to_bottom_within_a_panel():
    top = block("上", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0)
    bottom = block("下", (0.8, 0.6, 0.9, 0.8), panel=0, bubble=1)
    result = order_comic_blocks([bottom, top])
    assert [b.source_text for b in result.blocks] == ["上", "下"]


def test_vertical_columns_run_right_to_left_within_a_bubble():
    right_column = block("右列", (0.85, 0.1, 0.9, 0.9), panel=0, bubble=0)
    left_column = block("左列", (0.7, 0.1, 0.75, 0.9), panel=0, bubble=0)
    result = order_comic_blocks([left_column, right_column])
    assert [b.source_text for b in result.blocks] == ["右列", "左列"]


def test_lines_within_a_column_run_top_to_bottom():
    top = block("上", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0)
    bottom = block("下", (0.8, 0.6, 0.9, 0.8), panel=0, bubble=0)
    result = order_comic_blocks([bottom, top])
    assert [b.source_text for b in result.blocks] == ["上", "下"]


def test_ordinals_are_dense_and_zero_based():
    blocks = [
        block("三", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0),
        block("二", (0.8, 0.6, 0.9, 0.8), panel=0, bubble=1),
        block("一", (0.1, 0.1, 0.2, 0.3), panel=1, bubble=0),
    ]
    result = order_comic_blocks(blocks)
    assert [b.ordinal for b in result.blocks] == [0, 1, 2]


def test_user_order_is_not_overwritten_by_a_re_run():
    manual = block("手动", (0.1, 0.1, 0.2, 0.3), panel=1, bubble=0, order_source="user")
    sortable = block("自动", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0)
    result = order_comic_blocks([sortable, manual])
    # The user-ordered block is never re-sorted into RTL position.
    assert result.blocks[0].order_source == "user"
    assert result.blocks[0].source_text == "手动"


def test_empty_input_orders_to_empty():
    result = order_comic_blocks([])
    assert result.blocks == ()
    assert result.needs_review is False
