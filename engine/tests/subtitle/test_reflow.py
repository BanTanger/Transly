"""Reflow: one cue with two sentences, one sentence into two output cues, bilingual."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.subtitle import (
    CueSettings,
    SubtitleError,
    align_document,
    parse_document,
    reflow_document,
    wrap_lines,
)

LONG = "This deliberately long translation needs more than two display lines of space."


def settings(**overrides: object) -> CueSettings:
    base = CueSettings.for_language(
        "en",
        cps_limit=60,
        max_line_chars=20,
        min_duration_ms=100,
        max_duration_ms=7000,
    )
    fields = {
        "language": base.language,
        "bilingual": base.bilingual,
        "cps_limit": base.cps_limit,
        "max_line_chars": base.max_line_chars,
        "min_duration_ms": base.min_duration_ms,
        "max_duration_ms": base.max_duration_ms,
        "gap_ms": base.gap_ms,
    }
    fields.update(overrides)
    return CueSettings(**fields)  # type: ignore[arg-type]


def sentences_for(document):
    return align_document(document).sentences


def test_one_cue_with_two_sentences_reflows_to_two_cues(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    sentences = sentences_for(document)
    translations = {sentences[0].key: "Tomorrow.", sentences[1].key: "It is sunny today."}
    translations[sentences[2].key] = "Nice weather."

    cues = reflow_document(document, translations=translations, settings=settings())

    assert [cue.lines for cue in cues] == [
        ("Tomorrow.",),
        ("It is sunny today.",),
        ("Nice weather.",),
    ]
    assert [cue.source_ordinal for cue in cues] == [0, 0, 1]
    assert cues[0].start_ms == 1200
    assert cues[-1].end_ms == 6000


def test_one_sentence_can_need_two_output_cues_without_losing_text(fixtures: Path) -> None:
    document = parse_document((fixtures / "short-sentence.srt").read_text(encoding="utf-8"))
    sentence = sentences_for(document)[0]
    translations = {sentence.key: LONG, sentences_for(document)[1].key: "No."}

    cues = reflow_document(
        document,
        translations=translations,
        settings=settings(max_line_chars=12),
    )

    owned = [cue for cue in cues if cue.source_ordinal == 0]
    assert len(owned) > 1
    assert all(len(cue.lines) <= 2 for cue in owned)
    produced = " ".join(" ".join(cue.lines) for cue in owned)
    assert produced.split() == LONG.split()
    assert owned[0].start_ms == 1000
    assert owned[-1].end_ms == 2000


def test_bilingual_reflow_keeps_source_and_target_on_two_lines(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    sentences = sentences_for(document)
    translations = {sentence.key: "明日来ます。" for sentence in sentences}

    cues = reflow_document(
        document,
        translations=translations,
        settings=settings(bilingual=True, max_line_chars=20),
    )

    assert cues
    for cue in cues:
        assert 1 <= len(cue.lines) <= 2
    first = cues[0]
    assert first.lines[0] == "明日起きます。"
    assert first.lines[1] == "明日来ます。"


def test_missing_translation_is_a_typed_error(fixtures: Path) -> None:
    document = parse_document((fixtures / "short-sentence.srt").read_text(encoding="utf-8"))

    with pytest.raises(SubtitleError) as error:
        reflow_document(document, translations={}, settings=settings())

    assert error.value.code == "subtitle.reflow.missing_translation"
    assert error.value.entry == 1


def test_reflowed_cues_stay_inside_their_source_cue(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    sentences = sentences_for(document)
    translations = {sentence.key: LONG for sentence in sentences}

    cues = reflow_document(
        document, translations=translations, settings=settings(max_line_chars=10)
    )

    for cue in cues:
        source = document.cues[cue.source_ordinal]
        assert source.start_ms <= cue.start_ms < cue.end_ms <= source.end_ms
    for previous, current in zip(cues, cues[1:]):
        assert previous.end_ms <= current.start_ms


def test_a_split_sentence_exports_every_cue(fixtures: Path) -> None:
    from transly_engine.subtitle import export_bytes, parse_document as reparse

    document = parse_document((fixtures / "short-sentence.srt").read_text(encoding="utf-8"))
    sentences = sentences_for(document)
    translations = {sentences[0].key: LONG, sentences[1].key: "No."}
    limits = settings(max_line_chars=12, cps_limit=200, min_duration_ms=10)

    cues = reflow_document(document, translations=translations, settings=limits)
    owned = [cue for cue in cues if cue.source_ordinal == 0]
    assert len(owned) > 1

    payload = export_bytes(cues, "srt", limits)
    exported = reparse(payload.decode("utf-8"))

    assert exported.cue_count == len(cues)
    assert " ".join(" ".join(cue.lines) for cue in cues).split() == (
        LONG.split() + ["No."]
    )
    for fmt in ("ass", "vtt"):
        assert len(export_bytes(cues, fmt, limits)) > 0


def test_wrap_lines_never_drops_a_token() -> None:
    text = "alpha beta gamma delta epsilon"

    lines = wrap_lines(text, 10)

    assert all(len(line) <= 10 for line in lines)
    assert " ".join(lines).split() == text.split()
