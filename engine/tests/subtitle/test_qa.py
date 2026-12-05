"""QA gates: every hard limit blocks the export instead of shortening text."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.subtitle import (
    CueSettings,
    Cue,
    CueLine,
    SubtitleQaError,
    check_document,
    parse_document,
    reflow_document,
    align_document,
    write_export,
    export_bytes,
)

ZH = CueSettings.for_language("zh-Hans", gap_ms=0)


def cue(start: int, end: int, *lines: str) -> Cue:
    return Cue(
        ordinal=0,
        start_ms=start,
        end_ms=end,
        lines=tuple(CueLine(line, 0, len(line)) for line in lines),
    )


def codes(document: Cue) -> tuple[str, ...]:
    return check_document([document], ZH).codes()


def test_valid_cue_passes() -> None:
    assert codes(cue(1000, 3000, "こんにちは。")) == ()


def test_invalid_time_is_rejected() -> None:
    assert "subtitle.qa.invalid_time" in codes(cue(3000, 1000, "だめ。"))


def test_overlap_is_rejected() -> None:
    first = cue(1000, 4000, "最初。")
    second = cue(3000, 5000, "次。")

    report = check_document([first, second], ZH)

    assert "subtitle.qa.overlap" in report.codes()
    assert report.issues[0].cue_ordinal == 1


def test_cps_limit_is_rejected(fixtures: Path) -> None:
    document = parse_document((fixtures / "cps.srt").read_text(encoding="utf-8"))

    assert "subtitle.qa.cps" in check_document(document.cues, ZH).codes()


def test_line_length_limit_is_rejected(fixtures: Path) -> None:
    document = parse_document((fixtures / "line-length.srt").read_text(encoding="utf-8"))

    assert "subtitle.qa.line_length" in check_document(document.cues, ZH).codes()


def test_duration_limits_are_rejected(fixtures: Path) -> None:
    short = parse_document((fixtures / "duration-low.srt").read_text(encoding="utf-8"))
    long = parse_document((fixtures / "duration-high.srt").read_text(encoding="utf-8"))

    assert "subtitle.qa.duration_low" in check_document(short.cues, ZH).codes()
    assert "subtitle.qa.duration_high" in check_document(long.cues, ZH).codes()


def test_too_many_lines_is_rejected() -> None:
    assert "subtitle.qa.line_count" in codes(cue(1000, 4000, "a", "b", "c"))


@pytest.mark.parametrize(
    "name",
    ("cps.srt", "line-length.srt", "duration-low.srt", "duration-high.srt", "overlap.srt"),
)
def test_a_bad_document_never_writes_a_file(fixtures: Path, tmp_path: Path, name: str) -> None:
    document = parse_document((fixtures / name).read_text(encoding="utf-8"))
    target = tmp_path / f"{name}.srt"

    for fmt in ("srt", "ass", "vtt"):
        output = tmp_path / f"{name}.{fmt}"
        with pytest.raises(SubtitleQaError):
            write_export(output, document.cues, fmt, ZH)
        assert not output.exists()
    assert not target.exists()


def test_the_refusal_names_every_failing_cue(fixtures: Path) -> None:
    document = parse_document((fixtures / "overlap.srt").read_text(encoding="utf-8"))

    with pytest.raises(SubtitleQaError) as error:
        export_bytes(document.cues, "srt", ZH)

    assert [issue.cue_ordinal for issue in error.value.issues] == [1]


def test_qa_does_not_shorten_or_drop_text(fixtures: Path) -> None:
    document = parse_document((fixtures / "cps.srt").read_text(encoding="utf-8"))
    before = document.cues[0].text

    with pytest.raises(SubtitleQaError):
        export_bytes(document.cues, "srt", ZH)

    assert document.cues[0].text == before


def test_reflowed_output_is_export_ready(fixtures: Path) -> None:
    document = parse_document((fixtures / "two-sentences.srt").read_text(encoding="utf-8"))
    sentences = align_document(document).sentences
    settings = CueSettings.for_language("ja", cps_limit=40, max_line_chars=16, min_duration_ms=100)

    cues = reflow_document(
        document,
        translations={sentence.key: "明日来ます。" for sentence in sentences},
        settings=settings,
    )

    assert check_document(cues, settings).issues == ()
    payload = export_bytes(cues, "srt", settings)
    assert payload.startswith(b"1\n00:00:01,200 -->")
