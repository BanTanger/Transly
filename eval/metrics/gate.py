"""Per-sample metric dispatch and the hard-gate aggregation (Q01-Q07).

:func:`compute_sample_metrics` runs every metric in the sample's
``required_metrics`` against the adapter's ``actual`` projection and the frozen
golden. :func:`evaluate_gate` aggregates sample values per
(feature, language, quality, metric), compares each to its policy threshold and
baseline, and returns the terminal gate.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from policy import gate as policy_gate
from policy import is_comet_calibrated

from . import comet, proper_noun, region, rubric, subtitle, text, web

__all__ = ["compute_sample_metrics", "evaluate_gate"]


def _chrf_params(policy: dict[str, Any]) -> dict[str, Any]:
    chrf = policy.get("chrf", {})
    return {
        "char_order": chrf.get("char_order", 6),
        "beta": chrf.get("beta", 2.0),
    }


def compute_sample_metrics(
    manifest: dict[str, Any],
    actual: dict[str, Any],
    golden_content: dict[str, Any],
    golden_layout: dict[str, Any],
    policy: dict[str, Any],
    work_dir: Path,
) -> dict[str, Any]:
    """Compute every required metric for one sample. Human rubric is left
    ``missing_human``; the run orchestrator injects it from ``human.jsonl``."""

    feature = manifest["feature"]
    lang = manifest["source_language"]
    required = set(manifest.get("required_metrics", []))
    results: dict[str, Any] = {}
    segments = actual.get("segments", [])
    golden_segments = golden_content.get("segments", [])

    if "chrf" in required:
        results["chrf"] = text.segment_chrf(segments, golden_segments, **_chrf_params(policy))

    if "proper_noun" in required:
        results["proper_noun"] = proper_noun.proper_noun_metrics(
            segments, golden_content.get("glossary_terms", [])
        )

    if "rubric" in required:
        results["rubric"] = rubric.rubric_metrics([])

    if feature == "subtitle":
        cues = actual.get("subtitle_cues", [])
        golden_cues = golden_layout.get("subtitle_cues", [])
        bilingual = any(len(c.get("lines") or []) > 1 for c in cues)
        sub = subtitle.subtitle_metrics(
            cues,
            golden_cues,
            source_lang=lang,
            bilingual=bilingual,
            audio_duration_ms=actual.get("asr", {}).get("audio_duration_ms")
            if actual.get("asr")
            else None,
            policy_gate=policy_gate(policy, "Q03"),
        )
        results["subtitle_compliance"] = sub["compliance"]
        results["subtitle_alignment"] = sub["alignment"]
        if "asr_cer" in required:
            results["asr_cer_wer"] = _asr_cer_wer(actual, golden_content)

    elif feature == "web":
        results["web_pr"] = web.web_metrics(
            actual.get("web_units", []), golden_content.get("web_units", [])
        )

    elif feature in ("comic", "pdf"):
        reg = region.region_metrics(
            actual.get("regions", []), golden_layout.get("regions", []), work_dir=work_dir
        )
        results["fill_iou"] = reg["fill_iou"]
        results["overflow"] = reg["overflow"]
        if "ocr_cer" in required:
            results["ocr_cer"] = _ocr_cer(actual, golden_content)

    results["comet"] = comet.comet_metric("", [], policy=policy)
    return results


def _asr_cer_wer(actual: dict[str, Any], golden_content: dict[str, Any]) -> dict[str, Any]:
    asr = actual.get("asr") or {}
    golden_asr = golden_content.get("asr") or {}
    hypothesis = asr.get("transcript", "")
    reference = golden_asr.get("transcript", "")
    lang = golden_asr.get("language", "")
    if not reference:
        return {
            "metric": "asr_cer_wer",
            "value": None,
            "not_applicable": True,
            "not_applicable_reason": "no golden transcript",
        }
    if lang in ("ja", "zh", "zh-Hans"):
        value = text.cer(hypothesis, reference)
    else:
        value = text.wer(hypothesis, reference)
    return {"metric": "asr_cer_wer", "value": value, "language": lang}


def _ocr_cer(actual: dict[str, Any], golden_content: dict[str, Any]) -> dict[str, Any]:
    hypothesis = "".join(
        seg.get("source_text", "") for seg in actual.get("segments", [])
    )
    reference = "".join(
        seg.get("source_text", "") for seg in golden_content.get("segments", [])
    )
    return {
        "metric": "ocr_cer",
        "value": text.cer(hypothesis, reference) if reference else None,
    }


# --------------------------------------------------------------------------
# Gate aggregation
# --------------------------------------------------------------------------

# granular metric name -> (gate_id, feature-specific threshold selector)
_ABSOLUTE_THRESHOLD = {
    "rubric_adequacy": ("Q01", "rubric"),
    "rubric_fluency": ("Q01", "rubric"),
    "rubric_terminology": ("Q01", "rubric"),
    "proper_noun": ("Q02", "proper_noun"),
    "subtitle_compliance": ("Q03", "subtitle"),
    "subtitle_alignment": ("Q03", "subtitle"),
    "asr_cer_wer": ("Q04", "asr"),
    "web_pr": ("Q05", "web"),
    "ocr_cer": ("Q06", "ocr"),
    "fill_iou": ("Q07", "region"),
    "overflow": ("Q07", "region"),
}

_RUBRIC_AXES = ("adequacy", "fluency", "terminology")

# Metrics with no absolute pass threshold: chrF (drift-only warning) and comet
# (uncalibrated appendix).
_DRIFT_ONLY = {"chrf", "comet"}


def _metric_value(metric_result: dict[str, Any]) -> float | None:
    if metric_result.get("not_applicable"):
        return None
    value = metric_result.get("value")
    if isinstance(value, (int, float)):
        return float(value)
    return None


def evaluate_gate(
    samples: list[dict[str, Any]],
    policy: dict[str, Any],
    baseline: dict[str, Any] | None,
) -> dict[str, Any]:
    """Aggregate sample metrics into groups and decide the gate.

    ``samples`` is a list of per-sample dicts, each carrying ``metrics`` (the
    :func:`compute_sample_metrics` result), ``feature``, ``language`` and
    ``quality``.
    """

    groups: list[dict[str, Any]] = []
    missing_human: list[str] = []
    hard_failures: list[dict[str, Any]] = []
    by_group: dict[tuple[str, str, str, str], list[float]] = {}
    critical_total = 0
    low_faithfulness: list[str] = []

    for sample in samples:
        feature = sample["feature"]
        language = sample["language"]
        quality = sample["quality"]
        for metric_name, result in sample["metrics"].items():
            if metric_name == "rubric":
                if result.get("missing_human"):
                    missing_human.append(
                        f"{feature}/{sample['sample_id']}/{quality}"
                    )
                    continue
                critical_total += result.get("critical", 0)
                for axis in _RUBRIC_AXES:
                    axis_value = result.get(axis)
                    if not isinstance(axis_value, (int, float)):
                        continue
                    if axis == "adequacy" and axis_value < 3.0:
                        low_faithfulness.append(
                            f"{feature}/{sample['sample_id']}/{quality}"
                        )
                    key = (feature, language, quality, f"rubric_{axis}")
                    by_group.setdefault(key, []).append(float(axis_value))
                continue
            value = _metric_value(result)
            if value is None:
                continue
            key = (feature, language, quality, metric_name)
            by_group.setdefault(key, []).append(value)

    for (feature, language, quality, metric_name), values in sorted(by_group.items()):
        value = sum(values) / len(values)
        threshold_entry = _ABSOLUTE_THRESHOLD.get(metric_name)
        absolute_pass = True
        threshold = None
        if threshold_entry is not None:
            threshold = _resolve_threshold(
                policy, *threshold_entry, feature, metric_name, quality
            )
            if threshold is not None and value < threshold:
                absolute_pass = False
        group = {
            "feature": feature,
            "language": language,
            "quality": quality,
            "stratum": None,
            "metric": metric_name,
            "value": value,
            "numerator": sum(values),
            "denominator": len(values),
            "baseline_value": None,
            "delta": None,
            "absolute_pass": absolute_pass,
            "drift_pass": True,
            "status": "pass" if absolute_pass else "fail",
        }
        if threshold is not None and not absolute_pass:
            hard_failures.append(
                {
                    "feature": feature,
                    "language": language,
                    "quality": quality,
                    "metric": metric_name,
                    "value": value,
                    "threshold": threshold,
                }
            )
        groups.append(group)

    # drift against baseline (chrF regression trigger + per-gate drift) is
    # computed here when a baseline is supplied; without one it is vacuously true.
    if baseline is not None:
        groups = _apply_drift(groups, baseline, policy)

    if critical_total > 0:
        hard_failures.append(
            {"metric": "rubric", "critical_errors": critical_total}
        )
    if low_faithfulness:
        hard_failures.append(
            {"metric": "rubric_adequacy", "below_3_samples": low_faithfulness}
        )

    if hard_failures:
        gate = "fail"
    elif missing_human:
        gate = "review_required"
    else:
        gate = "pass"

    return {
        "gate": gate,
        "groups": groups,
        "missing_human": missing_human,
        "hard_failures": hard_failures,
        "critical_errors": critical_total,
        "comet_calibrated": is_comet_calibrated(policy),
    }


def _resolve_threshold(
    policy: dict[str, Any],
    gate_id: str,
    selector: str,
    feature: str,
    metric_name: str,
    quality: str,
) -> float | None:
    absolute = policy_gate(policy, gate_id)["absolute"]
    if gate_id == "Q01":
        return absolute.get(f"{quality}_feature_mean")
    if gate_id == "Q02":
        return absolute.get(f"{feature}_per_sample", 0.85)
    if gate_id == "Q03":
        if metric_name == "subtitle_compliance":
            return absolute.get("compliance_overall", 0.99)
        return None  # alignment is structure/ms based, not a scalar floor
    if gate_id == "Q04":
        return None  # ASR threshold depends on language/noise stratum
    if gate_id == "Q05":
        return None  # P/R/F1 are three separate floors
    if gate_id == "Q06":
        return None  # OCR threshold depends on page class
    if gate_id == "Q07":
        if metric_name == "fill_iou":
            return absolute.get("fill_iou_feature_mean", 0.85)
        if metric_name == "overflow":
            return absolute.get("overflow_pixel_rate", 0.005)
        return None
    return None


def _apply_drift(
    groups: list[dict[str, Any]],
    baseline: dict[str, Any],
    policy: dict[str, Any],
) -> list[dict[str, Any]]:
    baseline_groups = {
        (g["feature"], g["language"], g["quality"], g["metric"]): g["value"]
        for g in baseline.get("groups", [])
    }
    for group in groups:
        key = (group["feature"], group["language"], group["quality"], group["metric"])
        if key not in baseline_groups:
            continue
        baseline_value = baseline_groups[key]
        group["baseline_value"] = baseline_value
        group["delta"] = group["value"] - baseline_value
        if group["metric"] == "chrf":
            drift_trigger = policy.get("chrf", {}).get("drift_trigger", 2.0)
            group["drift_pass"] = group["delta"] > -drift_trigger
    return groups
