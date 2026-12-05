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


def test_stacked_panels_band_top_to_bottom_not_input_order():
    top = block("上", (0.7, 0.1, 0.9, 0.4), panel=0)
    bottom = block("下", (0.7, 0.6, 0.9, 0.9), panel=1)
    result = order_comic_blocks([bottom, top])
    assert [b.source_text for b in result.blocks] == ["上", "下"]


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


def test_mixed_orientation_keeps_vertical_columns_contiguous():
    vertical = block(
        "縦", (0.8, 0.1, 0.9, 0.9), panel=0, bubble=0, writing_mode="vertical_rl"
    )
    horizontal = block(
        "横", (0.1, 0.1, 0.6, 0.3), panel=0, bubble=0, writing_mode="horizontal_ltr"
    )
    result = order_comic_blocks([horizontal, vertical])
    assert [b.source_text for b in result.blocks] == ["縦", "横"]


def test_ordinals_are_dense_and_zero_based():
    blocks = [
        block("三", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0),
        block("二", (0.8, 0.6, 0.9, 0.8), panel=0, bubble=1),
        block("一", (0.1, 0.1, 0.2, 0.3), panel=1, bubble=0),
    ]
    result = order_comic_blocks(blocks)
    assert [b.ordinal for b in result.blocks] == [0, 1, 2]


def test_user_order_stays_at_its_position_not_hoisted_to_front():
    manual = block("手动", (0.1, 0.1, 0.2, 0.3), panel=1, bubble=0, order_source="user")
    sortable = block("自动", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0)
    result = order_comic_blocks([sortable, manual])
    # The user-ordered block keeps its input position (index 1), never re-sorted.
    assert result.blocks[1].order_source == "user"
    assert result.blocks[1].source_text == "手动"
    assert result.blocks[0].source_text == "自动"


def test_all_user_blocks_keep_their_relative_order():
    first = block("一", (0.8, 0.1, 0.9, 0.3), panel=0, bubble=0, order_source="user")
    second = block("二", (0.1, 0.1, 0.2, 0.3), panel=1, bubble=0, order_source="user")
    result = order_comic_blocks([second, first])
    assert [b.source_text for b in result.blocks] == ["二", "一"]


def test_overlapping_blocks_flag_review():
    a = block("A", (0.1, 0.1, 0.6, 0.6), panel=0, bubble=0)
    b = block("B", (0.5, 0.5, 0.9, 0.9), panel=0, bubble=1)
    result = order_comic_blocks([a, b])
    assert result.needs_review is True


def test_disjoint_blocks_do_not_flag_review():
    a = block("A", (0.1, 0.1, 0.4, 0.4), panel=0)
    b = block("B", (0.6, 0.6, 0.9, 0.9), panel=1)
    result = order_comic_blocks([a, b])
    assert result.needs_review is False


def test_empty_input_orders_to_empty():
    result = order_comic_blocks([])
    assert result.blocks == ()
    assert result.needs_review is False
