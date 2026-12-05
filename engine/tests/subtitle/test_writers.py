"""Writers: srt/ass/vtt bytes, round trips, ordering and determinism."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.subtitle import (
    CueSettings,
    TargetCue,
    export_bytes,
    parse_document,
    write_export,
)

SETTINGS = CueSettings.for_language("ja", cps_limit=60, max_line_chars=40, min_duration_ms=100)


def cues(fixtures: Path):
    return parse_document((fixtures / "sample.srt").read_text(encoding="utf-8")).cues


def test_srt_export_round_trips_through_the_parser(fixtures: Path) -> None:
    original = cues(fixtures)

    payload = export_bytes(original, "srt", SETTINGS)
    reparsed = parse_document(payload.decode("utf-8"))

    assert payload.endswith(b"\n")
    assert [(cue.start_ms, cue.end_ms, cue.text) for cue in reparsed.cues] == [
        (cue.start_ms, cue.end_ms, cue.text) for cue in original
    ]


def test_vtt_export_has_header_and_dotted_timestamps(fixtures: Path) -> None:
    payload = export_bytes(cues(fixtures), "vtt", SETTINGS).decode("utf-8")

    assert payload.startswith("WEBVTT\n")
    assert "00:00:01.200 --> 00:00:03.400" in payload
    assert "," not in payload.split("\n")[3]


def test_ass_export_has_events_and_centisecond_times(fixtures: Path) -> None:
    payload = export_bytes(cues(fixtures), "ass", SETTINGS).decode("utf-8")

    assert "[Events]" in payload
    assert "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text" in payload
    assert "Dialogue: 0,0:00:01.20,0:00:03.40,Default,,0,0,0,,明日起きます。" in payload
    # Multi-line cues keep their hard break.
    assert "今日は晴れです。\\N散歩に行きます。" in payload


def test_export_is_deterministic(fixtures: Path) -> None:
    for fmt in ("srt", "ass", "vtt"):
        assert export_bytes(cues(fixtures), fmt, SETTINGS) == export_bytes(
            cues(fixtures), fmt, SETTINGS
        )


def test_bilingual_cues_are_written_on_two_lines() -> None:
    target = [
        TargetCue(
            start_ms=1000,
            end_ms=3000,
            lines=("明日起きます。", "Tomorrow I arrive."),
            source_ordinal=0,
            source_start=0,
            source_end=10,
        )
    ]

    payload = export_bytes(target, "srt", SETTINGS)

    block = payload.decode("utf-8").split("\n\n")[0]
    assert block.splitlines()[2:] == ["明日起きます。", "Tomorrow I arrive."]


def test_write_export_replaces_the_file_atomically(fixtures: Path, tmp_path: Path) -> None:
    target = tmp_path / "out" / "sample.ass"
    target.parent.mkdir()
    target.write_text("stale", encoding="utf-8")

    result = write_export(target, cues(fixtures), "ass", SETTINGS)

    assert result == target
    assert target.read_text(encoding="utf-8").startswith("[Script Info]")
    assert list(target.parent.iterdir()) == [target]


def test_export_rejects_an_unknown_format(fixtures: Path) -> None:
    with pytest.raises(Exception) as error:
        export_bytes(cues(fixtures), "pdf", SETTINGS)
    assert getattr(error.value, "code") == "subtitle.unsupported_format"
