"""Parsing: five platform formats, a container text track, encodings and entries."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.subtitle import (
    EntryPoint,
    SubtitleError,
    parse_document,
    parse_local_srt,
    segment_candidates,
)

PLATFORM_FILES = (
    "sample.srt",
    "sample.ass",
    "sample.vtt",
    "sample.json3",
    "sample.srv3",
    "sample.ttml",
)


@pytest.mark.parametrize("name", PLATFORM_FILES)
def test_platform_formats_produce_valid_source_cues(fixtures: Path, name: str) -> None:
    document = parse_document((fixtures / name).read_text(encoding="utf-8"), source_language="ja")

    assert document.cue_count >= 2
    assert len({cue.key for cue in document.cues}) == document.cue_count
    previous_end = 0
    for cue in document.cues:
        assert cue.end_ms > cue.start_ms
        assert cue.start_ms >= previous_end
        previous_end = cue.end_ms
        assert cue.lines
        assert cue.text.strip()
        assert all(line.raw_end >= line.raw_start for line in cue.lines)


def test_container_text_track_produces_cues(fixtures: Path) -> None:
    document = parse_document((fixtures / "container-track.vtt").read_text(encoding="utf-8"))

    assert document.format == "vtt"
    assert document.cue_count == 1
    assert document.cues[0].text == "Hello from a container text track."
    assert (document.cues[0].start_ms, document.cues[0].end_ms) == (1000, 2500)


def test_bom_utf8_srt_parses_like_plain_srt(fixtures: Path) -> None:
    plain = parse_document((fixtures / "sample.srt").read_text(encoding="utf-8"))
    bom = parse_local_srt((fixtures / "bom.srt").read_bytes())

    assert bom.format == "srt"
    assert [(cue.start_ms, cue.end_ms, cue.text) for cue in bom.cues] == [
        (cue.start_ms, cue.end_ms, cue.text) for cue in plain.cues
    ]


def test_non_utf8_is_reported_at_its_entry(fixtures: Path) -> None:
    data = (fixtures / "non-utf8.srt").read_bytes()

    with pytest.raises(SubtitleError) as error:
        parse_local_srt(data)

    assert error.value.code == "subtitle.encoding"
    assert error.value.entry == 2


def test_local_entry_rejects_a_format_outside_the_whitelist(fixtures: Path) -> None:
    data = (fixtures / "sample.ass").read_bytes()

    with pytest.raises(SubtitleError) as error:
        parse_local_srt(data)
    assert error.value.code == "subtitle.local_entry"

    with pytest.raises(SubtitleError) as error:
        parse_document(data.decode("utf-8"), entry_point=EntryPoint.LOCAL)
    assert error.value.code == "subtitle.local_entry"


def test_invalid_time_is_rejected_with_the_entry(fixtures: Path) -> None:
    text = (fixtures / "invalid-time.srt").read_text(encoding="utf-8")

    with pytest.raises(SubtitleError) as error:
        parse_document(text)

    assert error.value.code == "subtitle.entry.invalid_time"
    assert error.value.entry == 1


def test_unknown_document_is_not_mistaken_for_subtitles() -> None:
    with pytest.raises(SubtitleError) as error:
        parse_document("just some prose without timestamps")
    assert error.value.code == "subtitle.unsupported_format"


def test_word_offsets_are_preserved_for_every_format(fixtures: Path) -> None:
    for name in PLATFORM_FILES:
        document = parse_document((fixtures / name).read_text(encoding="utf-8"))
        for cue in document.cues:
            assert cue.words, name
            offsets = [word.offset for word in cue.words]
            assert offsets == sorted(offsets), name
            assert offsets[0] == 0
            for word in cue.words:
                assert word.offset + len(word.text) <= len(cue.text)


@pytest.mark.parametrize("name", ("sample.ass", "sample.json3", "sample.srv3", "sample.ttml"))
def test_timed_formats_keep_real_word_times(fixtures: Path, name: str) -> None:
    document = parse_document((fixtures / name).read_text(encoding="utf-8"))
    first = document.cues[0]
    timed = [word for word in first.words if word.start_ms is not None]

    assert timed, f"{name} lost its word timing"
    for word in timed:
        assert word.start_ms is not None and word.end_ms is not None
        assert first.start_ms <= word.start_ms < word.end_ms <= first.end_ms


def test_plain_srt_words_carry_offsets_without_times(fixtures: Path) -> None:
    document = parse_document((fixtures / "sample.srt").read_text(encoding="utf-8"))

    assert document.cues[0].words
    assert all(word.start_ms is None and word.end_ms is None for word in document.cues[0].words)


def test_bom_offsets_still_address_the_callers_text(fixtures: Path) -> None:
    text = (fixtures / "bom.srt").read_text(encoding="utf-8")
    document = parse_document(text)

    assert document.text == text
    for candidate in segment_candidates(document):
        region = document.text[candidate["source_start"] : candidate["source_end"]]
        assert region == candidate["source_text"]
