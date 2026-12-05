"""Cue assembly: two-consecutive-frame confirmation, karaoke freeze, gaps."""

from __future__ import annotations

from transly_engine.hardsub import SampledFrame, assemble_cues, normalize_text


def _frame(pts: int, text: str, confidence: float = 0.95) -> SampledFrame:
    return SampledFrame(pts_ms=pts, dhash=pts, text=text, confidence=confidence)


def test_two_consecutive_frames_become_one_cue():
    frames = [
        _frame(500, "Hello world"),
        _frame(1000, "Hello world"),
    ]
    cues, warnings = assemble_cues(frames)
    assert len(cues) == 1
    assert cues[0].text == "Hello world"
    assert cues[0].start_ms == 500
    assert cues[0].end_ms == 1500
    assert cues[0].source == "hardsub"
    assert warnings == []


def test_single_frame_run_is_dropped_as_half_subtitle():
    frames = [
        _frame(500, "Half"),
        _frame(1000, "Full"),
        _frame(1500, "Full"),
    ]
    cues, _ = assemble_cues(frames)
    assert [cue.text for cue in cues] == ["Full"]


def test_gap_frame_does_not_fail_the_run():
    frames = [
        _frame(500, "Line one"),
        _frame(1000, "Line one"),
        _frame(1500, ""),
        _frame(2000, "Line two"),
        _frame(2500, "Line two"),
    ]
    cues, _ = assemble_cues(frames)
    assert [cue.text for cue in cues] == ["Line one", "Line two"]


def test_karaoke_window_is_frozen_and_warned():
    frames = [
        _frame(500, "A"),
        _frame(750, "B"),
        _frame(1000, "C"),
        _frame(1500, "stable"),
        _frame(2000, "stable"),
    ]
    cues, warnings = assemble_cues(frames, karaoke_window_ms=500)
    assert [cue.text for cue in cues] == ["stable"]
    assert any("karaoke" in warning for warning in warnings)


def test_low_confidence_marks_review():
    frames = [
        _frame(500, "Low", 0.4),
        _frame(1000, "Low", 0.4),
    ]
    cues, _ = assemble_cues(frames)
    assert cues[0].needs_review is True


def test_normalize_text_unifies_width_and_drops_punctuation():
    assert normalize_text("Ｈｅｌｌｏ　Ｗｏｒｌｄ！") == "HelloWorld"
    assert normalize_text("你好，世界。") == "你好世界"
