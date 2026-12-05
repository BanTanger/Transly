"""Metric tests (T27): automatic metric computations are deterministic and correct."""

from pathlib import Path

from metrics import proper_noun, region, subtitle, text, web


def test_chrf_identical_is_hundred():
    assert text.chrf("早上好", "早上好") == 100.0


def test_chrf_empty_hypothesis_is_zero():
    assert text.chrf("", "早上好") == 0.0


def test_chrf_partial_match_is_between():
    score = text.chrf("abc", "abd")
    assert 0.0 < score < 100.0


def test_cer_exact_match_is_zero():
    assert text.cer("hello", "hello") == 0.0


def test_cer_deletion():
    assert abs(text.cer("hell", "hello") - 0.2) < 1e-9


def test_cer_insertion():
    assert abs(text.cer("hello", "hell") - 0.25) < 1e-9


def test_cer_normalizes_punctuation_and_whitespace():
    # "hello!" vs "hello" → punctuation stripped → identical.
    assert text.cer("hello!", "hello") == 0.0
    assert text.cer("héllo", "hello") != 0.0  # diacritic preserved (NFC)


def test_wer_exact_and_deletion():
    assert text.wer("the cat sat", "the cat sat") == 0.0
    assert abs(text.wer("the cat", "the cat sat") - 1 / 3) < 1e-9


def test_grapheme_count_groups_combining_marks():
    # "e\u0301" is one grapheme (e + combining acute).
    assert text.grapheme_count("e\u0301") == 1
    assert text.grapheme_count("ab") == 2


def test_proper_noun_consistency_all_canonical():
    glossary = [
        {"term_id": "pn.X", "source": "アオイ", "preferred_target": "青井", "allowed_targets": ["青井"]}
    ]
    segments = [
        {"segment_id": "s1", "source_text": "アオイ、来た。", "translations": ["青井来了。"]},
        {"segment_id": "s2", "source_text": "アオイは強い。", "translations": ["青井很强。"]},
    ]
    result = proper_noun.proper_noun_metrics(segments, glossary)
    assert result["value"] == 1.0
    assert result["forced_term_hit_rate"] == 1.0


def test_proper_noun_omission_counts_as_failure():
    glossary = [
        {"term_id": "pn.X", "source": "アオイ", "preferred_target": "青井", "allowed_targets": ["青井"]}
    ]
    segments = [
        {"segment_id": "s1", "source_text": "アオイ、来た。", "translations": [""]},
    ]
    result = proper_noun.proper_noun_metrics(segments, glossary)
    assert result["value"] == 0.0
    assert result["forced_term_hit_rate"] == 0.0


def test_proper_noun_not_applicable_without_terms():
    result = proper_noun.proper_noun_metrics([], [])
    assert result["not_applicable"] is True


def _cue(start, end, lines):
    return {"start_ms": start, "end_ms": end, "lines": lines}


def test_subtitle_compliance_cps_and_lines():
    gate = {
        "absolute": {
            "zh_cps": 9,
            "zh_line_chars": 16,
            "en_cps": 20,
            "en_line_chars": 42,
            "max_lines": 2,
            "min_duration_ms": 834,
            "max_duration_ms": 7000,
        }
    }
    # 8 chars over 2s = 4 CPS, one line -> compliant.
    cues = [_cue(0, 2000, ["你好世界你好世界"])]
    result = subtitle.cue_compliance(
        cues,
        source_lang="zh",
        bilingual=False,
        zh_cps=9,
        zh_line_chars=16,
        en_cps=20,
        en_line_chars=42,
        max_lines=2,
        min_duration_ms=834,
        max_duration_ms=7000,
    )
    assert result["value"] == 1.0
    assert result["per_sample_pass"] is True


def test_subtitle_compliance_rejects_cps_over_limit():
    # 20 chars over 1s = 20 CPS > 9 -> non-compliant.
    cues = [_cue(0, 1000, ["你好世界你好世界你好世界你好世界你好世界"])]
    result = subtitle.cue_compliance(
        cues,
        source_lang="zh",
        bilingual=False,
        zh_cps=9,
        zh_line_chars=16,
        en_cps=20,
        en_line_chars=42,
        max_lines=2,
        min_duration_ms=834,
        max_duration_ms=7000,
    )
    assert result["value"] == 0.0


def test_subtitle_alignment_flags_overlap_and_bad_gap():
    cues = [_cue(0, 1000, ["a"]), _cue(950, 2000, ["b"])]
    result = subtitle.structure_alignment(
        cues,
        [],
        audio_duration_ms=2000,
        head_tail_deviation_ms=1000,
        boundary_p95_ms=300,
        boundary_max_ms=1000,
    )
    assert result["structure_compliant"] is False


def test_web_prf1_exact_match():
    golden = [{"unit_id": "u1", "label": "body", "source_text": "hello world", "ordinal": 0}]
    actual = [{"unit_id": "u1", "label": "body", "text": "hello world", "ordinal": 0}]
    result = web.web_prf1(actual, golden)
    assert result["precision"] == 1.0
    assert result["recall"] == 1.0
    assert result["f1"] == 1.0


def test_web_prf1_missing_tail_reduces_recall():
    golden = [
        {"unit_id": "u1", "label": "body", "source_text": "abcd", "ordinal": 0},
        {"unit_id": "u2", "label": "body", "source_text": "efgh", "ordinal": 1},
    ]
    actual = [{"unit_id": "u1", "label": "body", "text": "abcd", "ordinal": 0}]
    result = web.web_prf1(actual, golden)
    assert result["recall"] < 1.0
    assert result["precision"] == 1.0


def test_web_prf1_order_inversion_detected():
    golden = [
        {"unit_id": "u1", "label": "body", "source_text": "a", "ordinal": 0},
        {"unit_id": "u2", "label": "body", "source_text": "b", "ordinal": 1},
    ]
    actual = [
        {"unit_id": "u2", "label": "body", "text": "b", "ordinal": 1},
        {"unit_id": "u1", "label": "body", "text": "a", "ordinal": 0},
    ]
    result = web.web_prf1(actual, golden)
    assert result["order_inversions"] >= 1


def test_polygon_area_and_iou():
    square = [(0, 0), (10, 0), (10, 10), (0, 10)]
    assert region.polygon_area(square) == 100.0
    assert region.polygon_iou(square, square) == 1.0
    disjoint = [(20, 20), (30, 20), (30, 30), (20, 30)]
    assert region.polygon_iou(square, disjoint) == 0.0


def test_fill_iou_perfect_and_missing():
    golden = [{"block_id": "b1", "placement_polygon_px": [(0, 0), (10, 0), (10, 10), (0, 10)]}]
    predicted = [{"block_id": "b1", "placement_polygon_px": [(0, 0), (10, 0), (10, 10), (0, 10)]}]
    result = region.fill_iou(predicted, golden)
    assert result["value"] == 1.0
    assert result["per_sample_pass"] is True


def test_fill_iou_missing_prediction_penalized():
    golden = [
        {"block_id": "b1", "placement_polygon_px": [(0, 0), (10, 0), (10, 10), (0, 10)]},
        {"block_id": "b2", "placement_polygon_px": [(20, 0), (30, 0), (30, 10), (20, 10)]},
    ]
    predicted = [
        {"block_id": "b1", "placement_polygon_px": [(0, 0), (10, 0), (10, 10), (0, 10)]}
    ]
    result = region.fill_iou(predicted, golden)
    assert result["value"] == 0.5
