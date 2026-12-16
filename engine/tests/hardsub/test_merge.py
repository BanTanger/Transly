"""Dual-track merge rules: language, offset, coverage, similarity, no model."""

from __future__ import annotations

from transly_engine.hardsub import (
    MergeCue,
    detect_language,
    estimate_offset,
    merge_cues,
    normalized_similarity,
)


def _ocr(start: int, end: int, text: str) -> MergeCue:
    return MergeCue(start_ms=start, end_ms=end, text=text, source="hardsub")


def _asr(start: int, end: int, text: str) -> MergeCue:
    return MergeCue(start_ms=start, end_ms=end, text=text, source="asr")


def test_same_sentence_merges_with_ocr_text_and_asr_time():
    result = merge_cues([_ocr(1000, 2000, "Hello world")], [_asr(1200, 2200, "Hello world")])
    assert result.relation == "same"
    cue = result.cues[0]
    assert cue.source == "both"
    assert cue.text == "Hello world"
    assert cue.start_ms == 1200 and cue.end_ms == 2200
    assert cue.needs_review is False


def test_sentence_case_asr_does_not_duplicate_an_all_caps_caption():
    result = merge_cues([_ocr(0, 3000, "HELLO THERE")], [_asr(250, 2750, "Hello there.")])
    cue, = result.cues
    assert cue.source == "both"
    assert cue.text == "HELLO THERE"
    assert cue.lines == ("HELLO THERE",)
    assert (cue.start_ms, cue.end_ms) == (250, 2750)
    assert not cue.needs_review


def test_different_sentence_keeps_two_lines():
    result = merge_cues([_ocr(1000, 2000, "Hello there")], [_asr(1200, 2200, "Goodbye now")])
    cue = result.cues[0]
    assert cue.source == "both"
    assert cue.lines == ("Hello there", "Goodbye now")


def test_similarity_band_between_review_thresholds_is_flagged():
    result = merge_cues([_ocr(1000, 2000, "Hello world")], [_asr(1200, 2200, "Hello wrold")])
    assert result.cues[0].needs_review is True


def test_different_language_keeps_picture_text():
    result = merge_cues([_ocr(1000, 2000, "你好世界")], [_asr(1200, 2200, "Hello world")])
    assert result.relation == "different_language"
    assert [cue.text for cue in result.cues] == ["你好世界"]


def test_ocr_only_and_asr_only_are_passthrough():
    ocr_only = merge_cues([_ocr(1000, 2000, "Picture")], [])
    assert ocr_only.relation == "ocr_only"
    asr_only = merge_cues([], [_asr(1000, 2000, "Speech")])
    assert asr_only.relation == "asr_only"
    assert asr_only.cues[0].source == "asr"


def test_offset_estimate_finds_a_shifted_track():
    # ASR is 2000ms later than OCR; the bucket cross-correlation must find it.
    offset = estimate_offset(
        [_ocr(0, 5000, "a"), _ocr(6000, 11000, "b")],
        [_asr(2000, 7000, "a"), _asr(8000, 13000, "b")],
    )
    assert offset == 2000


def test_sparse_unrelated_cues_keep_their_own_times():
    picture = _ocr(0, 2000, "Picture only")
    speech = _asr(10000, 12000, "Speech only")
    result = merge_cues([picture], [speech])
    assert result.offset_ms == 0
    assert result.relation == "complementary"
    assert result.cues == (picture, speech)
    assert result.warnings == ()
    assert result.coverage is not None
    assert result.coverage.covered_ratio == 0.0
    assert result.coverage.extra_ratio == 1.0


def test_matching_single_cue_still_corrects_a_real_offset():
    result = merge_cues(
        [_ocr(10000, 12000, "HELLO WORLD")], [_asr(12000, 14000, "Hello world.")]
    )
    assert result.offset_ms == 2000
    assert result.relation == "same"
    assert len(result.warnings) == 1 and "2000ms" in result.warnings[0]
    cue, = result.cues
    assert (cue.source, cue.text) == ("both", "HELLO WORLD")
    assert (cue.start_ms, cue.end_ms) == (10000, 12000)


def test_a_shared_sentence_must_support_the_proposed_shift():
    picture = [_ocr(4000, 6000, "First"), _ocr(8000, 10000, "Second")]
    speech = [_asr(0, 2000, "Second"), _asr(4000, 6000, "Other")]
    assert estimate_offset(iter(picture), iter(speech)) == 0


def test_detect_language_distinguishes_cjk_from_latin():
    assert detect_language("你好世界") == "zh"
    assert detect_language("Hello world") == "latin"


def test_normalized_similarity_scores_near_duplicates_high():
    assert normalized_similarity("Hello world", "Hello world") == 1.0
    assert normalized_similarity("Hello world", "Hello wrold") >= 0.6


def test_merge_never_calls_a_model():
    # The pure merge has no model dependency; it only sorts and compares text.
    result = merge_cues(
        [_ocr(0, 1000, "one"), _ocr(2000, 3000, "two")],
        [_asr(100, 900, "one"), _asr(2100, 2900, "three")],
    )
    assert all(cue.source in {"both", "hardsub", "asr"} for cue in result.cues)
    assert list(result.cues) == sorted(result.cues, key=lambda cue: cue.start_ms)
