"""Frozen transcription of the #17 Q01-Q07 hard gates.

This module is the independent source of truth for the policy file. The policy
loader compares ``eval/policy/v1.json`` against :data:`FROZEN_POLICY` field by
field; any missing gate or a locally rewritten value is a policy error, exactly
as ticket T27 acceptance #3 requires.

Values are transcribed from ``docs/design/17-eval.md`` §指标计算与硬门限 and
``docs/spec.md`` Q01-Q07. Do not edit either file alone; a threshold change must
bump the policy ``id`` and be reflected here, in ``v1.json`` and in the tests.
"""

from __future__ import annotations

# The canonical gate transcription. The loader compares the loaded policy's
# ``gates``, ``chrf`` and ``comet`` objects against these exactly.
FROZEN_POLICY = {
    "comet": {
        "calibrated": False,
        "checkpoint": None,
        "note": (
            "ja→zh calibration corpus (40 samples) is unavailable; COMET is "
            "reported as an uncalibrated appendix and never gates a release."
        ),
    },
    "chrf": {
        "implementation": "sacreBLEU chrF",
        "char_order": 6,
        "word_order": 0,
        "beta": 2,
        "lowercase": False,
        "drift_trigger": 2.0,
    },
    "gates": {
        "Q01": {
            "metric": "rubric",
            "absolute": {
                "fast_feature_mean": 3.5,
                "standard_feature_mean": 4.0,
                "refined_feature_mean": 4.2,
                "per_sample_faithfulness": 3.0,
                "critical_tolerance": 0,
            },
            "drift": {
                "feature_mean_drop": 0.2,
                "single_sample_drop": 1.0,
                "new_critical_allowed": 0,
            },
        },
        "Q02": {
            "metric": "proper_noun",
            "absolute": {
                "subtitle_per_sample": 0.90,
                "comic_per_sample": 0.90,
                "web_per_sample": 0.85,
                "pdf_per_sample": 0.85,
                "preferred_target_hit_rate": 1.0,
            },
            "drift": {
                "feature_macro_mean_drop_pp": 2.0,
                "new_preferred_target_errors_allowed": 0,
            },
        },
        "Q03": {
            "metric": "subtitle",
            "absolute": {
                "compliance_overall": 0.99,
                "compliance_per_sample": 0.95,
                "structure_compliance": 1.0,
                "head_tail_deviation_ms": 1000,
                "sentence_boundary_p95_ms": 300,
                "sentence_boundary_max_ms": 1000,
                "min_duration_ms": 834,
                "max_duration_ms": 7000,
                "max_lines": 2,
                "zh_cps": 9,
                "zh_line_chars": 16,
                "en_cps": 20,
                "en_line_chars": 42,
                "bilingual_cps_fraction": 0.5,
            },
            "drift": {
                "compliance_drop_pp": 0.5,
                "new_per_sample_fail_allowed": 0,
                "new_structure_errors_allowed": 0,
                "p95_increase_ms": 50,
            },
        },
        "Q04": {
            "metric": "asr_cer_wer",
            "absolute": {
                "ja_clean_cer": 0.12,
                "ja_noisy_cer": 0.20,
                "en_clean_wer": 0.10,
                "en_noisy_wer": 0.20,
                "per_sample_slack_pp": 0.10,
                "silence_hallucination": 0,
            },
            "drift": {
                "group_increase_pp": 0.02,
                "single_sample_increase_pp": 0.03,
                "new_silence_hallucination_allowed": 0,
            },
        },
        "Q05": {
            "metric": "web_pr",
            "absolute": {
                "macro_precision": 0.95,
                "macro_recall": 0.95,
                "macro_f1": 0.95,
                "per_page_precision": 0.90,
                "per_page_recall": 0.90,
                "order_inversions": 0,
            },
            "drift": {
                "prf1_drop_pp": 0.01,
                "new_order_errors_allowed": 0,
            },
        },
        "Q06": {
            "metric": "ocr_cer",
            "absolute": {
                "comic_cer": 0.08,
                "comic_per_page_cer": 0.15,
                "scanned_pdf_cer": 0.05,
                "scanned_pdf_per_doc_cer": 0.10,
                "born_digital_pdf_cer": 0.01,
                "born_digital_pdf_per_doc_cer": 0.02,
            },
            "drift": {
                "feature_increase_pp": 0.01,
                "single_sample_increase_pp": 0.02,
            },
        },
        "Q07": {
            "metric": "region",
            "absolute": {
                "fill_iou_feature_mean": 0.85,
                "fill_iou_per_sample": 0.75,
                "overflow_pixel_rate": 0.005,
                "overflow_block_rate": 0.02,
                "protected_intrusion": 0,
                "missing_glyph": 0,
                "truncated_glyph": 0,
                "below_min_font": 0,
                "structure_compliance": 1.0,
                "visual_defects": 0,
            },
            "drift": {
                "fill_iou_feature_mean_drop": 0.02,
                "fill_iou_per_sample_drop": 0.05,
                "overflow_pixel_increase_pp": 0.001,
                "overflow_block_increase_pp": 0.01,
                "zero_tolerance_new_allowed": 0,
                "new_visual_defects_allowed": 0,
            },
        },
    },
}

# Keys that must be present in every gate object of the policy file.
GATE_IDS = ("Q01", "Q02", "Q03", "Q04", "Q05", "Q06", "Q07")

# Quality tiers used by the rubric gate and the request ``qualities`` field.
QUALITIES = ("fast", "standard", "refined")


def frozen_policy() -> dict:
    """Return a deep copy of the frozen transcription."""

    import copy

    return copy.deepcopy(FROZEN_POLICY)
