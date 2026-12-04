"""`segment` stage: deterministic scalar ranges, repeated lines, exact slices."""

from __future__ import annotations

from dataclasses import dataclass

import pytest

from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.translate.segmentation import (
    SegmentationError,
    split_sentences,
)


@dataclass
class FakeContext:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict


def context(source_text: str, source_lang: str = "en") -> FakeContext:
    return FakeContext(
        stage="segment",
        payload={"source_text": source_text, "source_lang": source_lang},
        input_refs=({"type": "capture", "capture_token": "selection-1"},),
        options={"output_format": "none"},
    )


def test_candidates_are_exact_slices_with_disjoint_scalar_ranges():
    source = "Hello, world! Second line? Last."
    sentences = split_sentences(source)
    assert [sentence.text for sentence in sentences] == [
        "Hello, world!",
        "Second line?",
        "Last.",
    ]
    previous_end = 0
    for sentence in sentences:
        assert source[sentence.start : sentence.end] == sentence.text
        assert sentence.start >= previous_end
        previous_end = sentence.end
        assert sentence.locator == f"text:{sentence.start}-{sentence.end}"


def test_unicode_scalars_not_utf16_offsets():
    source = "😀你好。再见。"
    sentences = split_sentences(source)
    assert [(sentence.start, sentence.end, sentence.text) for sentence in sentences] == [
        (0, 4, "😀你好。"),
        (4, 7, "再见。"),
    ]


def test_repeated_lines_keep_distinct_locators():
    source = "Same.\n\nSame."
    sentences = split_sentences(source)
    assert [sentence.text for sentence in sentences] == ["Same.", "Same."]
    assert sentences[0].start != sentences[1].start
    assert sentences[0].locator != sentences[1].locator


def test_punctuation_and_internal_newline_are_preserved():
    source = "Line one\nLine two!"
    sentences = split_sentences(source)
    assert len(sentences) == 1
    assert sentences[0].text == source
    assert "\n" in sentences[0].text


def test_terminator_runs_and_closing_quotes_stay_with_the_sentence():
    sentences = split_sentences('Wait... "What?!" Done.')
    assert [sentence.text for sentence in sentences] == ['Wait...', '"What?!"', "Done."]


def test_decimal_point_is_not_a_sentence_boundary():
    sentences = split_sentences("Pi is 3.14 today.")
    assert [sentence.text for sentence in sentences] == ["Pi is 3.14 today."]


def test_blank_line_splits_without_a_terminator():
    sentences = split_sentences("First line\n\nSecond line")
    assert [sentence.text for sentence in sentences] == ["First line", "Second line"]


def test_whitespace_only_text_is_rejected():
    with pytest.raises(SegmentationError):
        split_sentences(" \n\t ")


def test_dispatch_returns_validated_segment_output():
    dispatcher = build_dispatcher()
    output = dispatcher.dispatch(context("One. Two."))
    assert [item["source_text"] for item in output["segments"]] == ["One.", "Two."]
    assert [item["origin_locator"] for item in output["segments"]] == [
        "text:0-4",
        "text:5-9",
    ]
    assert all(
        item["source_start"] < item["source_end"] for item in output["segments"]
    )
