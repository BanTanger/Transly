"""Alignment: one cue with two sentences, durable addresses, no cue swallowing."""

from __future__ import annotations

from pathlib import Path

from transly_engine.subtitle import align_cue, align_document, parse_document


def test_one_cue_with_two_sentences_keeps_both(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    report = align_document(document)

    first = report.cue_to_sentences[0]
    assert len(first) == 2
    assert [report.sentences[position].text for position in first] == [
        "明日起きます。",
        "今日は晴れです。",
    ]
    assert report.cue_to_sentences[1] == (2,)
    assert report.sentences[2].text == "いい天気ですね。"


def test_every_sentence_names_its_cue_in_both_directions(fixtures: Path) -> None:
    document = parse_document((fixtures / "sample.srt").read_text(encoding="utf-8"))
    report = align_document(document)

    for ordinal, positions in report.cue_to_sentences.items():
        for position in positions:
            assert report.sentence_to_cue[position] == ordinal
    assert sorted(report.sentence_to_cue) == list(range(len(report.sentences)))


def test_sentence_ranges_are_ordered_and_disjoint(fixtures: Path) -> None:
    for name in ("sample.srt", "sample.ass", "sample.vtt", "sample.json3", "sample.srv3", "sample.ttml"):
        document = parse_document((fixtures / name).read_text(encoding="utf-8"))
        report = align_document(document)
        previous_end = 0
        for sentence in report.sentences:
            assert sentence.text
            assert sentence.raw_start >= previous_end, name
            assert sentence.raw_end > sentence.raw_start, name
            assert sentence.raw_end <= len(document.text), name
            previous_end = sentence.raw_end


def test_repeated_lines_keep_distinct_sentence_keys() -> None:
    text = (
        "1\n00:00:01,000 --> 00:00:02,000\nSame line.\n\n"
        "2\n00:00:02,100 --> 00:00:03,000\nSame line.\n"
    )
    report = align_document(parse_document(text))

    assert [sentence.text for sentence in report.sentences] == ["Same line.", "Same line."]
    assert report.sentences[0].key != report.sentences[1].key
    assert report.sentences[0].raw_start != report.sentences[1].raw_start


def test_alignment_does_not_reach_into_the_next_cue(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    second = align_cue(document.cues[1])

    assert len(second) == 1
    assert second[0].cue.start_ms == 4200
    assert second[0].text == "いい天気ですね。"
