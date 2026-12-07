"""Metric tests (T27): automatic metric computations are deterministic and correct."""

from pathlib import Path

from metrics import evaluate_gate, proper_noun, region, subtitle, text, web
from policy import load_policy

POLICY = load_policy(Path(__file__).resolve().parents[1] / "policy" / "v1.json")


def _sample(feature, sample_id, metrics, quality="standard", language="ja", tags=None, required=None):
    return {
        "feature": feature,
        "sample_id": sample_id,
        "quality": quality,
        "language": language,
        "tags": tags or [],
        "required_metrics": required or [],
        "status": "complete",
        "metrics": metrics,
    }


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


# --------------------------------------------------------------------------
# Gate aggregation (finding 4)
# --------------------------------------------------------------------------

def _region_sample(pixel_rate=0.0, fill_iou=1.0, required=("fill_iou", "overflow")):
    metrics = {
        "fill_iou": {
            "metric": "fill_iou", "value": fill_iou, "per_sample_pass": True,
        },
        "overflow": {
            "metric": "overflow", "pixel_rate": pixel_rate, "block_rate": 0.0,
            "value": pixel_rate, "per_sample_pass": True,
            "protected_intrusion": 0, "missing_glyph": 0,
            "truncated_glyph": 0, "below_min_font": 0,
        },
    }
    return _sample("comic", "com-01", metrics, required=list(required))


def test_overflow_ceiling_zero_passes():
    result = evaluate_gate([_region_sample(pixel_rate=0.0)], POLICY, None)
    assert result["gate"] == "pass"


def test_overflow_ceiling_high_fails():
    # 1% pixel overflow exceeds the 0.5% ceiling, and it must fail even though
    # the value is small (the ceiling, not floor, direction).
    result = evaluate_gate([_region_sample(pixel_rate=0.01)], POLICY, None)
    assert result["gate"] == "fail"


def test_ocr_cer_ceiling_born_digital_floor():
    metrics = {"ocr_cer": {"metric": "ocr_cer", "value": 0.9, "page_class": "born_digital"}}
    sample = _sample("pdf", "pdf-01", metrics, required=["ocr_cer"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"


def test_ocr_cer_ceiling_below_floor_passes():
    metrics = {"ocr_cer": {"metric": "ocr_cer", "value": 0.005, "page_class": "born_digital"}}
    sample = _sample("pdf", "pdf-01", metrics, required=["ocr_cer"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "pass"


def test_required_metric_missing_fails():
    # A sample that declares ocr_cer but never computed it must not pass.
    sample = _sample("pdf", "pdf-01", {}, required=["ocr_cer"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"


def test_drift_computed_against_baseline():
    metrics = {
        "fill_iou": {"metric": "fill_iou", "value": 0.80, "per_sample_pass": True},
        "overflow": {
            "metric": "overflow", "pixel_rate": 0.0, "block_rate": 0.0, "value": 0.0,
            "per_sample_pass": True, "protected_intrusion": 0, "missing_glyph": 0,
            "truncated_glyph": 0, "below_min_font": 0,
        },
    }
    sample = _sample("comic", "com-01", metrics, required=["fill_iou", "overflow"])
    baseline = {
        "groups": [
            {
                "feature": "comic", "language": "ja", "quality": "standard",
                "metric": "fill_iou", "stratum": None, "value": 0.90,
            }
        ]
    }
    result = evaluate_gate([sample], POLICY, baseline)
    # 0.80 vs 0.90 baseline: fill_iou dropped 0.10 > 0.02 drift ceiling.
    assert result["gate"] == "fail"
    group = next(g for g in result["groups"] if g["metric"] == "fill_iou")
    assert group["baseline_value"] == 0.90
    assert abs(group["delta"] - (-0.10)) < 1e-9
    assert group["drift_pass"] is False


def test_proper_noun_preferred_target_hit_rate_enforced():
    metrics = {
        "proper_noun": {
            "metric": "proper_noun", "value": 0.95, "forced_term_hit_rate": 0.5,
        }
    }
    sample = _sample("comic", "com-01", metrics, required=["proper_noun"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"


def test_asr_silence_hallucination_zero_tolerance():
    metrics = {
        "asr_cer_wer": {
            "metric": "asr_cer_wer", "value": 0.01, "language": "ja",
            "stratum": "clean", "silence_hallucinations": 1,
        }
    }
    sample = _sample("subtitle", "sub-15", metrics, required=["asr_cer"], tags=["asr_required", "clean_audio"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"


# --------------------------------------------------------------------------
# chrF drift (finding 1): review_required above a 2-point drop
# --------------------------------------------------------------------------

def _chrf_baseline(value):
    return {
        "groups": [
            {
                "feature": "subtitle", "language": "ja", "quality": "standard",
                "metric": "chrf", "stratum": None, "value": value,
            }
        ]
    }


def test_chrf_drift_above_trigger_is_review_required():
    sample = _sample(
        "subtitle", "sub-01",
        {"chrf": {"metric": "chrf", "value": 80.0}},
        required=["chrf"],
    )
    result = evaluate_gate([sample], POLICY, _chrf_baseline(95.0))
    assert result["gate"] == "review_required"
    assert result["drift_reviews"]
    group = next(g for g in result["groups"] if g["metric"] == "chrf")
    assert group["baseline_value"] == 95.0
    assert abs(group["delta"] - (-15.0)) < 1e-9
    assert group["drift_pass"] is False


def test_chrf_drift_within_trigger_passes():
    sample = _sample(
        "subtitle", "sub-01",
        {"chrf": {"metric": "chrf", "value": 93.0}},
        required=["chrf"],
    )
    result = evaluate_gate([sample], POLICY, _chrf_baseline(95.0))
    assert result["gate"] == "pass"
    assert result["drift_reviews"] == []


# --------------------------------------------------------------------------
# Q07 structure/visual (finding 3)
# --------------------------------------------------------------------------

def _region_metrics(structure=None, visual=None):
    metrics = {
        "fill_iou": {"metric": "fill_iou", "value": 1.0, "per_sample_pass": True},
        "overflow": {
            "metric": "overflow", "pixel_rate": 0.0, "block_rate": 0.0, "value": 0.0,
            "per_sample_pass": True, "protected_intrusion": 0, "missing_glyph": 0,
            "truncated_glyph": 0, "below_min_font": 0,
        },
    }
    if structure is not None:
        metrics["structure"] = structure
    if visual is not None:
        metrics["visual"] = visual
    return metrics


def test_q07_structure_compliance_violation_fails():
    metrics = _region_metrics(
        structure={"metric": "structure", "structure_compliance": 0.0},
        visual={"metric": "visual", "visual_defects": 0},
    )
    sample = _sample("pdf", "pdf-01", metrics, required=["fill_iou", "overflow", "structure", "visual"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "structure_compliance" for f in result["hard_failures"])


def test_q07_visual_defects_violation_fails():
    metrics = _region_metrics(
        structure={"metric": "structure", "structure_compliance": 1.0},
        visual={"metric": "visual", "visual_defects": 1},
    )
    sample = _sample("comic", "com-01", metrics, required=["fill_iou", "overflow", "structure", "visual"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "visual_defects" for f in result["hard_failures"])


def test_q07_structure_and_visual_compliant_passes():
    metrics = _region_metrics(
        structure={"metric": "structure", "structure_compliance": 1.0},
        visual={"metric": "visual", "visual_defects": 0},
    )
    sample = _sample("pdf", "pdf-01", metrics, required=["fill_iou", "overflow", "structure", "visual"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "pass"


def test_q07_structure_visual_missing_human_is_review_required():
    metrics = _region_metrics(
        structure={"metric": "structure", "structure_compliance": None, "missing_human": True},
        visual={"metric": "visual", "visual_defects": None, "missing_human": True},
    )
    sample = _sample("pdf", "pdf-01", metrics, required=["fill_iou", "overflow", "structure", "visual"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "review_required"


# --------------------------------------------------------------------------
# Per-sample drift clauses (finding 3): Q01/Q03/Q04/Q06
# --------------------------------------------------------------------------

def _samples_baseline(sample_dict):
    return {"samples": [sample_dict]}


def test_q01_single_sample_rubric_drop_fails():
    metrics = {
        "rubric": {
            "metric": "rubric", "value": 4.0,
            "adequacy": 4.0, "fluency": 4.0, "terminology": 4.0, "critical": 0,
        }
    }
    sample = _sample("subtitle", "sub-01", metrics, required=["rubric"])
    baseline = _samples_baseline(
        {
            "feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
            "metrics": {
                "rubric": {
                    "metric": "rubric", "value": 5.5,
                    "adequacy": 5.5, "fluency": 4.0, "terminology": 4.0, "critical": 0,
                }
            },
        }
    )
    result = evaluate_gate([sample], POLICY, baseline)
    assert result["gate"] == "fail"
    assert any(
        f.get("metric") == "rubric" and f.get("axis") == "adequacy"
        for f in result["hard_failures"]
    )


def test_q03_p95_increase_drift_fails():
    metrics = {
        "subtitle_alignment": {
            "metric": "subtitle_alignment", "structure_compliant": True,
            "boundary_p95_ms": 120, "boundary_max_ms": 200, "per_sample_pass": True,
        }
    }
    sample = _sample("subtitle", "sub-01", metrics, required=["timing"])
    baseline = _samples_baseline(
        {
            "feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
            "metrics": {
                "subtitle_alignment": {
                    "metric": "subtitle_alignment", "structure_compliant": True,
                    "boundary_p95_ms": 50, "boundary_max_ms": 200,
                }
            },
        }
    )
    result = evaluate_gate([sample], POLICY, baseline)
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "subtitle_boundary_p95" for f in result["hard_failures"])


def test_q04_single_sample_asr_increase_drift_fails():
    metrics = {
        "asr_cer_wer": {
            "metric": "asr_cer_wer", "value": 0.10, "language": "ja",
            "stratum": "clean", "silence_hallucinations": 0,
        }
    }
    sample = _sample("subtitle", "sub-15", metrics, required=["asr_cer"], tags=["asr_required"])
    baseline = _samples_baseline(
        {
            "feature": "subtitle", "sample_id": "sub-15", "quality": "standard",
            "metrics": {
                "asr_cer_wer": {
                    "metric": "asr_cer_wer", "value": 0.05, "language": "ja",
                    "stratum": "clean", "silence_hallucinations": 0,
                }
            },
        }
    )
    result = evaluate_gate([sample], POLICY, baseline)
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "asr_cer_wer" for f in result["hard_failures"])


def test_q06_single_sample_ocr_increase_drift_fails():
    metrics = {
        "ocr_cer": {"metric": "ocr_cer", "value": 0.05, "page_class": "scanned"},
    }
    sample = _sample("pdf", "pdf-01", metrics, required=["ocr_cer"])
    baseline = _samples_baseline(
        {
            "feature": "pdf", "sample_id": "pdf-01", "quality": "standard",
            "metrics": {
                "ocr_cer": {"metric": "ocr_cer", "value": 0.02, "page_class": "scanned"},
            },
        }
    )
    result = evaluate_gate([sample], POLICY, baseline)
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "ocr_cer" for f in result["hard_failures"])


# --------------------------------------------------------------------------
# Q07 per-sample drift clauses (finding 3): fill_iou drop + overflow block-rate
# --------------------------------------------------------------------------

def _q07_metrics(fill_iou_value, block_rate):
    return {
        "fill_iou": {"metric": "fill_iou", "value": fill_iou_value, "per_sample_pass": True},
        "overflow": {
            "metric": "overflow", "pixel_rate": 0.0, "block_rate": block_rate, "value": 0.0,
            "per_sample_pass": True, "protected_intrusion": 0, "missing_glyph": 0,
            "truncated_glyph": 0, "below_min_font": 0,
        },
    }


def _q07_baseline(fill_iou_value, block_rate):
    return _samples_baseline(
        {
            "feature": "comic", "sample_id": "com-01", "quality": "standard",
            "metrics": _q07_metrics(fill_iou_value, block_rate),
        }
    )


def test_q07_fill_iou_per_sample_drop_beyond_fails():
    sample = _sample("comic", "com-01", _q07_metrics(0.80, 0.0), required=["fill_iou", "overflow"])
    result = evaluate_gate([sample], POLICY, _q07_baseline(0.90, 0.0))
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "fill_iou" for f in result["hard_failures"])


def test_q07_fill_iou_per_sample_drop_within_passes():
    sample = _sample("comic", "com-01", _q07_metrics(0.88, 0.0), required=["fill_iou", "overflow"])
    result = evaluate_gate([sample], POLICY, _q07_baseline(0.90, 0.0))
    assert result["gate"] == "pass"


def test_q07_overflow_block_increase_beyond_fails():
    sample = _sample("comic", "com-01", _q07_metrics(1.0, 0.02), required=["fill_iou", "overflow"])
    result = evaluate_gate([sample], POLICY, _q07_baseline(1.0, 0.0))
    assert result["gate"] == "fail"
    assert any(f.get("metric") == "overflow_block_rate" for f in result["hard_failures"])


def test_q07_overflow_block_increase_within_passes():
    sample = _sample("comic", "com-01", _q07_metrics(1.0, 0.005), required=["fill_iou", "overflow"])
    result = evaluate_gate([sample], POLICY, _q07_baseline(1.0, 0.0))
    assert result["gate"] == "pass"


# --------------------------------------------------------------------------
# missing_human dedupe (finding 4): structure + visual pending -> one entry
# --------------------------------------------------------------------------

def test_missing_human_deduped_when_structure_and_visual_pending():
    metrics = _region_metrics(
        structure={"metric": "structure", "structure_compliance": None, "missing_human": True},
        visual={"metric": "visual", "visual_defects": None, "missing_human": True},
    )
    sample = _sample("pdf", "pdf-01", metrics, required=["fill_iou", "overflow", "structure", "visual"])
    result = evaluate_gate([sample], POLICY, None)
    assert result["gate"] == "review_required"
    assert result["missing_human"] == ["pdf/pdf-01/standard"]
