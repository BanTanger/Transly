"""Page classification and the assemble (sentence) stage."""

from __future__ import annotations

from transly_engine.pdf import assemble_segments, classify_page, needs_ocr, split_sentences
from transly_engine.pdf.types import PdfTextBlock


def _block(text: str, page: int, ordinal: int) -> PdfTextBlock:
    x = 0.1 * (ordinal + 1)
    return PdfTextBlock(
        source_text=text,
        polygon=((x, 0.1), (x + 0.2, 0.1), (x + 0.2, 0.2), (x, 0.2)),
        bbox=(x, 0.1, x + 0.2, 0.2),
        writing_mode="horizontal_ltr",
        locator=f"pdf:page:{page}:line:{ordinal}",
        page_index=page,
    )


def test_classify_page_signals():
    assert classify_page(has_text=True, has_image=False) == "born_digital"
    assert classify_page(has_text=False, has_image=True) == "scanned"
    assert classify_page(has_text=True, has_image=True) == "mixed"
    assert classify_page(has_text=False, has_image=False) == "scanned"


def test_needs_ocr_only_for_non_text_pages():
    assert not needs_ocr("born_digital")
    assert needs_ocr("scanned")
    assert needs_ocr("mixed")


def test_split_sentences_keeps_terminators():
    spans = split_sentences("Hello world. Next sentence!")
    assert [text for text, _, _ in spans] == ["Hello world.", "Next sentence!"]


def test_split_sentences_without_terminator_is_one_sentence():
    spans = split_sentences("No period here")
    assert [text for text, _, _ in spans] == ["No period here"]


def test_cross_page_sentence_is_one_segment():
    first = _block("This is a sentence that spans", 0, 0)
    second = _block("across the two pages.", 1, 0)
    segments = assemble_segments((first, second))
    assert len(segments) == 1
    segment = segments[0]
    assert segment.source_text == "This is a sentence that spans across the two pages."
    assert len(segment.blocks) == 2
    assert {block.page_index for block in segment.blocks} == {0, 1}
    # Per-block source ranges are monotonic, non-overlapping and cover the text.
    ranges = [(block.source_start, block.source_end) for block in segment.blocks]
    assert ranges == sorted(ranges)
    assert ranges[0][1] <= ranges[1][0]
    assert segment.source_text[ranges[0][0] : ranges[0][1]] == first.source_text
    assert segment.source_text[ranges[1][0] : ranges[1][1]] == second.source_text


def test_two_sentences_on_one_page_are_two_segments():
    blocks = (_block("First sentence.", 0, 0), _block("Second sentence.", 0, 1))
    segments = assemble_segments(blocks)
    assert [segment.source_text for segment in segments] == [
        "First sentence.",
        "Second sentence.",
    ]


def test_empty_blocks_yield_no_segments():
    assert assemble_segments(()) == ()
