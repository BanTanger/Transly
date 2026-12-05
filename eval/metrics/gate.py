"""Per-sample metric dispatch and the hard-gate aggregation (Q01-Q07).

:func:`compute_sample_metrics` runs every metric in the sample's
``required_metrics`` against the adapter's ``actual`` projection and the frozen
golden. :func:`evaluate_gate` applies every Q01-Q07 threshold at the correct
scope — per sample, per feature/language/quality group, and against the baseline
drift — with the correct direction (a floor is a ``>=`` pass, a ceiling a ``<=``
pass), and returns the terminal gate.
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
            results["asr_cer_wer"] = _asr_cer_wer(actual, golden_content, manifest)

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
            results["ocr_cer"] = _ocr_cer(actual, golden_content, manifest)
        if "structure" in required:
            results["structure"] = region.structure_metrics([])
        if "visual" in required:
            results["visual"] = region.visual_metrics([])

    results["comet"] = comet.comet_metric("", [], policy=policy)
    return results


def _asr_stratum(manifest: dict[str, Any]) -> str:
    tags = set(manifest.get("tags", []))
    return "noisy" if "noisy_audio" in tags else "clean"


def _asr_cer_wer(
    actual: dict[str, Any], golden_content: dict[str, Any], manifest: dict[str, Any]
) -> dict[str, Any]:
    asr = actual.get("asr") or {}
    golden_asr = golden_content.get("asr") or {}
    hypothesis = asr.get("transcript", "")
    reference = golden_asr.get("transcript", "")
    lang = golden_asr.get("language") or manifest.get("source_language", "")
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
    silence_hallucinations = 0
    intervals = golden_asr.get("speech_intervals_ms") or []
    for cue in asr.get("cues") or []:
        start = cue.get("start_ms")
        end = cue.get("end_ms")
        if not (isinstance(start, int) and isinstance(end, int)):
            continue
        if not any(start < iv_end and end > iv_start for iv_start, iv_end in intervals):
            silence_hallucinations += 1
    return {
        "metric": "asr_cer_wer",
        "value": value,
        "language": lang,
        "stratum": _asr_stratum(manifest),
        "silence_hallucinations": silence_hallucinations,
    }


def _ocr_page_class(feature: str, manifest: dict[str, Any]) -> str:
    if feature == "comic":
        return "comic"
    tags = set(manifest.get("tags", []))
    if "born_digital" in tags:
        return "born_digital"
    if "scanned" in tags:
        return "scanned"
    if "mixed_text_scan" in tags:
        return "mixed"
    return "scanned"


def _ocr_cer(
    actual: dict[str, Any], golden_content: dict[str, Any], manifest: dict[str, Any]
) -> dict[str, Any]:
    hypothesis = "".join(
        seg.get("source_text", "") for seg in actual.get("segments", [])
    )
    reference = "".join(
        seg.get("source_text", "") for seg in golden_content.get("segments", [])
    )
    return {
        "metric": "ocr_cer",
        "value": text.cer(hypothesis, reference) if reference else None,
        "page_class": _ocr_page_class(manifest.get("feature", "pdf"), manifest),
    }


# --------------------------------------------------------------------------
# Gate aggregation
# --------------------------------------------------------------------------

# Coarse manifest ``required_metrics`` name -> computed metric keys it obligates.
# ``visual`` and ``structure`` are human/structural checks with no single
# automatic scalar; they are enforced through the human rubric path (the
# structure/visual metrics carry ``missing_human`` until a human record binds).
_REQUIRED_TO_KEYS = {
    "rubric": ["rubric"],
    "proper_noun": ["proper_noun"],
    "chrf": ["chrf"],
    "ocr_cer": ["ocr_cer"],
    "fill_iou": ["fill_iou"],
    "overflow": ["overflow"],
    "structure": ["structure"],
    "visual": ["visual"],
    "cps": ["subtitle_compliance"],
    "line_length": ["subtitle_compliance"],
    "timing": ["subtitle_alignment"],
    "asr_cer": ["asr_cer_wer"],
    "web_pr": ["web_pr"],
}

# Metrics whose ``not_applicable`` is a legitimate sample state, not a gap.
_LEGIT_NA = {"proper_noun", "comet"}

_RUBRIC_AXES = ("adequacy", "fluency", "terminology")

# Direction a gate compares in. A floor fails when value < threshold; a ceiling
# fails when value > threshold. This fixes the inverted overflow/CER comparison.
_FLOOR = "floor"
_CEILING = "ceiling"


def _below(value: float, threshold: float) -> bool:
    return value < threshold


def _above(value: float, threshold: float) -> bool:
    return value > threshold


def _absolute(absolute: dict[str, Any], key: str, default: float = 0.0) -> float:
    value = absolute.get(key, default)
    return float(value) if isinstance(value, (int, float)) else default


def _proper_noun_floor(policy: dict[str, Any], feature: str) -> float:
    absolute = policy_gate(policy, "Q02")["absolute"]
    return _absolute(absolute, f"{feature}_per_sample", 0.85)


def _asr_floor(policy: dict[str, Any], language: str, stratum: str) -> float:
    absolute = policy_gate(policy, "Q04")["absolute"]
    if language in ("ja", "zh", "zh-Hans"):
        return _absolute(absolute, "ja_clean_cer" if stratum == "clean" else "ja_noisy_cer")
    return _absolute(absolute, "en_clean_wer" if stratum == "clean" else "en_noisy_wer")


def _ocr_floors(policy: dict[str, Any], page_class: str) -> tuple[float, float]:
    """Return (group floor, per-sample floor) for an OCR page class."""

    absolute = policy_gate(policy, "Q06")["absolute"]
    if page_class == "comic":
        return _absolute(absolute, "comic_cer"), _absolute(absolute, "comic_per_page_cer")
    if page_class == "born_digital":
        return (
            _absolute(absolute, "born_digital_pdf_cer"),
            _absolute(absolute, "born_digital_pdf_per_doc_cer"),
        )
    return (
        _absolute(absolute, "scanned_pdf_cer"),
        _absolute(absolute, "scanned_pdf_per_doc_cer"),
    )


def _group_threshold(
    policy: dict[str, Any],
    metric_name: str,
    quality: str,
    stratum: str | None,
) -> tuple[str, float | None]:
    """Return (direction, threshold) for a group-level aggregate, or ``None``."""

    if metric_name.startswith("rubric_"):
        absolute = policy_gate(policy, "Q01")["absolute"]
        return _FLOOR, _absolute(absolute, f"{quality}_feature_mean")
    if metric_name == "subtitle_compliance":
        return _FLOOR, _absolute(policy_gate(policy, "Q03")["absolute"], "compliance_overall")
    if metric_name == "asr_cer_wer":
        # stratum is encoded in the group key; the floor is derived in _asr_floor
        return _CEILING, None
    if metric_name in ("web_precision", "web_recall", "web_f1"):
        absolute = policy_gate(policy, "Q05")["absolute"]
        return _FLOOR, _absolute(absolute, f"macro_{metric_name[len('web_'):]}")
    if metric_name == "ocr_cer":
        return _CEILING, None
    if metric_name == "fill_iou":
        return _FLOOR, _absolute(policy_gate(policy, "Q07")["absolute"], "fill_iou_feature_mean")
    if metric_name == "overflow":
        return _CEILING, _absolute(policy_gate(policy, "Q07")["absolute"], "overflow_pixel_rate")
    return _FLOOR, None


def evaluate_gate(
    samples: list[dict[str, Any]],
    policy: dict[str, Any],
    baseline: dict[str, Any] | None,
) -> dict[str, Any]:
    """Apply every Q01-Q07 gate and return the terminal gate.

    ``samples`` carry ``feature``, ``sample_id``, ``language``, ``quality``,
    ``tags``, ``required_metrics`` and ``metrics``. Per-sample floors/ceilings are
    checked individually; group aggregates are checked per
    (feature, language, quality, metric, stratum). Drift is computed against the
    baseline's group values when supplied.
    """

    groups: list[dict[str, Any]] = []
    missing_human: set[str] = set()
    hard_failures: list[dict[str, Any]] = []
    group_values: dict[tuple, list[float]] = {}

    for sample in samples:
        feature = sample["feature"]
        language = sample["language"]
        quality = sample["quality"]
        sample_id = f"{feature}/{sample['sample_id']}/{quality}"
        metrics = sample.get("metrics", {})
        tags = set(sample.get("tags", []))
        required = sample.get("required_metrics", [])

        if sample.get("status") == "incomplete":
            hard_failures.append(
                {"metric": "sample", "sample": sample_id, "reason": "sample incomplete"}
            )
            continue

        # Manifest required metrics must be computed and valid.
        for req in required:
            for key in _REQUIRED_TO_KEYS.get(req, []):
                result = metrics.get(key)
                if result is None:
                    hard_failures.append(
                        {
                            "metric": key,
                            "sample": sample_id,
                            "reason": f"required metric {req!r} not computed",
                        }
                    )
                elif result.get("not_applicable") and key not in _LEGIT_NA:
                    hard_failures.append(
                        {
                            "metric": key,
                            "sample": sample_id,
                            "reason": f"required metric {req!r} not applicable",
                        }
                    )

        # chrF: no absolute pass threshold; reported per sample and drift-checked
        # against the baseline (review_required above a 2-point drop, Q#17).
        chrf_result = metrics.get("chrf")
        if chrf_result and not chrf_result.get("not_applicable"):
            chrf_value = chrf_result.get("value")
            if isinstance(chrf_value, (int, float)):
                group_values.setdefault(
                    (feature, language, quality, "chrf", None), []
                ).append(float(chrf_value))

        # Q01 rubric: per-sample faithfulness, critical zero-tolerance, axes.
        rubric_result = metrics.get("rubric")
        if rubric_result:
            if rubric_result.get("missing_human"):
                missing_human.add(sample_id)
            else:
                critical = rubric_result.get("critical", 0) or 0
                if critical > 0:
                    hard_failures.append(
                        {"metric": "rubric", "sample": sample_id, "critical_errors": critical}
                    )
                faithfulness = _absolute(
                    policy_gate(policy, "Q01")["absolute"], "per_sample_faithfulness", 3.0
                )
                adequacy = rubric_result.get("adequacy")
                if isinstance(adequacy, (int, float)) and adequacy < faithfulness:
                    hard_failures.append(
                        {
                            "metric": "rubric_adequacy",
                            "sample": sample_id,
                            "value": adequacy,
                            "threshold": faithfulness,
                        }
                    )
                for axis in _RUBRIC_AXES:
                    axis_value = rubric_result.get(axis)
                    if isinstance(axis_value, (int, float)):
                        group_values.setdefault(
                            (feature, language, quality, f"rubric_{axis}", None), []
                        ).append(float(axis_value))

        # Q02 proper noun: per-sample floor + forced-term hit rate.
        pn = metrics.get("proper_noun")
        if pn and not pn.get("not_applicable"):
            value = pn.get("value")
            floor = _proper_noun_floor(policy, feature)
            if isinstance(value, (int, float)):
                if value < floor:
                    hard_failures.append(
                        {
                            "metric": "proper_noun",
                            "sample": sample_id,
                            "value": value,
                            "threshold": floor,
                        }
                    )
                group_values.setdefault(
                    (feature, language, quality, "proper_noun", None), []
                ).append(float(value))
            hit_rate = pn.get("forced_term_hit_rate")
            if hit_rate is not None and hit_rate < 1.0:
                hard_failures.append(
                    {
                        "metric": "preferred_target_hit_rate",
                        "sample": sample_id,
                        "value": hit_rate,
                        "threshold": 1.0,
                    }
                )

        # Q03 subtitle readability + structure/timing.
        compliance = metrics.get("subtitle_compliance")
        if compliance:
            value = compliance.get("value")
            per_sample = _absolute(
                policy_gate(policy, "Q03")["absolute"], "compliance_per_sample", 0.95
            )
            if isinstance(value, (int, float)):
                if value < per_sample:
                    hard_failures.append(
                        {
                            "metric": "subtitle_compliance",
                            "sample": sample_id,
                            "value": value,
                            "threshold": per_sample,
                        }
                    )
                group_values.setdefault(
                    (feature, language, quality, "subtitle_compliance", None), []
                ).append(float(value))
        alignment = metrics.get("subtitle_alignment")
        if alignment:
            q03 = policy_gate(policy, "Q03")["absolute"]
            if not alignment.get("structure_compliant"):
                hard_failures.append({"metric": "subtitle_structure", "sample": sample_id})
            if (alignment.get("boundary_p95_ms") or 0) > _absolute(
                q03, "sentence_boundary_p95_ms"
            ):
                hard_failures.append({"metric": "subtitle_boundary_p95", "sample": sample_id})
            if (alignment.get("boundary_max_ms") or 0) > _absolute(
                q03, "sentence_boundary_max_ms"
            ):
                hard_failures.append({"metric": "subtitle_boundary_max", "sample": sample_id})

        # Q04 ASR CER/WER: per-sample ceiling + silence hallucination.
        asr = metrics.get("asr_cer_wer")
        if asr and not asr.get("not_applicable"):
            if (asr.get("silence_hallucinations") or 0) > 0:
                hard_failures.append(
                    {
                        "metric": "silence_hallucination",
                        "sample": sample_id,
                        "zero_tolerance": True,
                    }
                )
            value = asr.get("value")
            if isinstance(value, (int, float)):
                stratum = asr.get("stratum") or _asr_stratum(sample)
                lang = asr.get("language") or language
                group_floor = _asr_floor(policy, lang, stratum)
                slack = _absolute(policy_gate(policy, "Q04")["absolute"], "per_sample_slack_pp")
                per_sample = group_floor + slack
                if value > per_sample:
                    hard_failures.append(
                        {
                            "metric": "asr_cer_wer",
                            "sample": sample_id,
                            "value": value,
                            "threshold": per_sample,
                        }
                    )
                group_values.setdefault(
                    (feature, language, quality, "asr_cer_wer", stratum), []
                ).append(float(value))

        # Q05 web body precision/recall/F1 + order.
        web_pr = metrics.get("web_pr")
        if web_pr:
            if not web_pr.get("per_page_pass"):
                hard_failures.append({"metric": "web_per_page", "sample": sample_id})
            if (web_pr.get("order_inversions") or 0) > 0:
                hard_failures.append({"metric": "web_order", "sample": sample_id})
            for sub in ("precision", "recall", "f1"):
                value = web_pr.get(sub)
                if isinstance(value, (int, float)):
                    group_values.setdefault(
                        (feature, language, quality, f"web_{sub}", None), []
                    ).append(float(value))

        # Q06 OCR CER: per-sample ceiling by page class.
        ocr = metrics.get("ocr_cer")
        if ocr and not ocr.get("not_applicable"):
            value = ocr.get("value")
            if isinstance(value, (int, float)):
                page_class = ocr.get("page_class") or _ocr_page_class(feature, sample)
                _group_floor, per_floor = _ocr_floors(policy, page_class)
                if value > per_floor:
                    hard_failures.append(
                        {
                            "metric": "ocr_cer",
                            "sample": sample_id,
                            "value": value,
                            "threshold": per_floor,
                        }
                    )
                group_values.setdefault(
                    (feature, language, quality, "ocr_cer", page_class), []
                ).append(float(value))

        # Q07 region: fill IoU per-sample floor + overflow ceilings + zero tolerance.
        fill_iou = metrics.get("fill_iou")
        if fill_iou and not fill_iou.get("not_applicable"):
            value = fill_iou.get("value")
            per_sample = _absolute(policy_gate(policy, "Q07")["absolute"], "fill_iou_per_sample")
            if isinstance(value, (int, float)):
                if value < per_sample:
                    hard_failures.append(
                        {
                            "metric": "fill_iou",
                            "sample": sample_id,
                            "value": value,
                            "threshold": per_sample,
                        }
                    )
                group_values.setdefault(
                    (feature, language, quality, "fill_iou", None), []
                ).append(float(value))
        overflow = metrics.get("overflow")
        if overflow and not overflow.get("not_applicable"):
            q07 = policy_gate(policy, "Q07")["absolute"]
            pixel_rate = overflow.get("pixel_rate")
            block_rate = overflow.get("block_rate")
            if isinstance(pixel_rate, (int, float)) and pixel_rate > _absolute(
                q07, "overflow_pixel_rate"
            ):
                hard_failures.append(
                    {
                        "metric": "overflow",
                        "sample": sample_id,
                        "value": pixel_rate,
                        "threshold": _absolute(q07, "overflow_pixel_rate"),
                    }
                )
            if isinstance(block_rate, (int, float)) and block_rate > _absolute(
                q07, "overflow_block_rate"
            ):
                hard_failures.append(
                    {
                        "metric": "overflow_block_rate",
                        "sample": sample_id,
                        "value": block_rate,
                        "threshold": _absolute(q07, "overflow_block_rate"),
                    }
                )
            for zero_key in (
                "protected_intrusion",
                "missing_glyph",
                "truncated_glyph",
                "below_min_font",
            ):
                if (overflow.get(zero_key) or 0) > 0:
                    hard_failures.append(
                        {"metric": zero_key, "sample": sample_id, "zero_tolerance": True}
                    )
            group_values.setdefault(
                (feature, language, quality, "overflow", None), []
            ).append(float(pixel_rate) if isinstance(pixel_rate, (int, float)) else 0.0)

        # Q07 structure (floor 1.0) and visual defects (ceiling 0): human checks
        # for comic/pdf. Missing human review defers to review_required, exactly
        # like the rubric; a model score never fills them in.
        structure = metrics.get("structure")
        if structure:
            if structure.get("missing_human"):
                missing_human.add(sample_id)
            else:
                compliance = structure.get("structure_compliance")
                if isinstance(compliance, (int, float)) and compliance < 1.0:
                    hard_failures.append(
                        {
                            "metric": "structure_compliance",
                            "sample": sample_id,
                            "value": compliance,
                            "threshold": 1.0,
                        }
                    )
        visual = metrics.get("visual")
        if visual:
            if visual.get("missing_human"):
                missing_human.add(sample_id)
            else:
                defects = visual.get("visual_defects") or 0
                if defects > 0:
                    hard_failures.append(
                        {
                            "metric": "visual_defects",
                            "sample": sample_id,
                            "value": defects,
                            "threshold": 0,
                        }
                    )

    # Group-level aggregates.
    for (feature, language, quality, metric_name, stratum), values in sorted(group_values.items()):
        value = sum(values) / len(values)
        direction, threshold = _group_threshold(policy, metric_name, quality, stratum)
        if threshold is None and metric_name in ("asr_cer_wer", "ocr_cer"):
            # Stratum-derived thresholds need the group's stratum.
            if metric_name == "asr_cer_wer":
                direction, threshold = _CEILING, _asr_floor(policy, language, stratum or "clean")
            else:
                direction, threshold = _CEILING, _ocr_floors(policy, stratum or "comic")[0]
        absolute_pass = True
        if threshold is not None:
            if direction == _CEILING:
                absolute_pass = not _above(value, threshold)
            else:
                absolute_pass = not _below(value, threshold)
        group = {
            "feature": feature,
            "language": language,
            "quality": quality,
            "stratum": stratum,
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

    drift_reviews: list[dict[str, Any]] = []
    if baseline is not None:
        groups, drift_failures, drift_reviews = _apply_drift(groups, baseline, policy)
        hard_failures.extend(drift_failures)
        hard_failures.extend(_apply_sample_drift(samples, baseline, policy))

    if hard_failures:
        gate = "fail"
    elif drift_reviews or missing_human:
        gate = "review_required"
    else:
        gate = "pass"

    return {
        "gate": gate,
        "groups": groups,
        "missing_human": sorted(missing_human),
        "hard_failures": hard_failures,
        "drift_reviews": drift_reviews,
        "comet_calibrated": is_comet_calibrated(policy),
    }


def _drift_direction_threshold(
    policy: dict[str, Any], metric_name: str
) -> tuple[str, float]:
    """Return (drift_kind, threshold) for a group's drift against the baseline.

    ``drift_kind`` is ``"drop"`` (a floor metric getting worse) or ``"increase"``
    (a ceiling metric getting worse). The threshold is the tolerated magnitude.
    """

    if metric_name.startswith("rubric_"):
        return "drop", _absolute(policy_gate(policy, "Q01")["drift"], "feature_mean_drop")
    if metric_name == "proper_noun":
        return "drop", _absolute(
            policy_gate(policy, "Q02")["drift"], "feature_macro_mean_drop_pp"
        )
    if metric_name == "subtitle_compliance":
        return "drop", _absolute(policy_gate(policy, "Q03")["drift"], "compliance_drop_pp")
    if metric_name == "asr_cer_wer":
        return "increase", _absolute(policy_gate(policy, "Q04")["drift"], "group_increase_pp")
    if metric_name in ("web_precision", "web_recall", "web_f1"):
        return "drop", _absolute(policy_gate(policy, "Q05")["drift"], "prf1_drop_pp")
    if metric_name == "ocr_cer":
        return "increase", _absolute(policy_gate(policy, "Q06")["drift"], "feature_increase_pp")
    if metric_name == "fill_iou":
        return "drop", _absolute(
            policy_gate(policy, "Q07")["drift"], "fill_iou_feature_mean_drop"
        )
    if metric_name == "overflow":
        return "increase", _absolute(
            policy_gate(policy, "Q07")["drift"], "overflow_pixel_increase_pp"
        )
    if metric_name == "chrf":
        return "drop", float(policy.get("chrf", {}).get("drift_trigger", 2.0))
    return "drop", 0.0


def _apply_drift(
    groups: list[dict[str, Any]],
    baseline: dict[str, Any],
    policy: dict[str, Any],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], list[dict[str, Any]]]:
    """Compute per-group drift against the baseline.

    Returns ``(groups, failures, reviews)``. ``failures`` are hard drift
    regressions (gate ``fail``); ``reviews`` are chrF-only drops that defer to
    ``review_required`` because chrF has no absolute pass threshold (#17).
    """

    baseline_groups = {
        (g["feature"], g["language"], g["quality"], g["metric"], g.get("stratum")): g["value"]
        for g in baseline.get("groups", [])
    }
    failures: list[dict[str, Any]] = []
    reviews: list[dict[str, Any]] = []
    for group in groups:
        key = (
            group["feature"],
            group["language"],
            group["quality"],
            group["metric"],
            group.get("stratum"),
        )
        if key not in baseline_groups:
            continue
        baseline_value = baseline_groups[key]
        group["baseline_value"] = baseline_value
        group["delta"] = group["value"] - baseline_value
        drift_kind, threshold = _drift_direction_threshold(policy, group["metric"])
        delta = group["delta"]
        worse = (drift_kind == "increase" and delta > threshold) or (
            drift_kind == "drop" and -delta > threshold
        )
        if worse:
            group["drift_pass"] = False
            drift = {
                "feature": group["feature"],
                "language": group["language"],
                "quality": group["quality"],
                "metric": group["metric"],
                "delta": delta,
                "threshold": threshold,
            }
            if group["metric"] == "chrf":
                reviews.append(drift)
            else:
                failures.append(drift)
    return groups, failures, reviews


def _apply_sample_drift(
    samples: list[dict[str, Any]],
    baseline: dict[str, Any],
    policy: dict[str, Any],
) -> list[dict[str, Any]]:
    """Per-sample drift against the baseline for the Q01/Q03/Q04/Q06/Q07 clauses.

    The group drift above compares aggregate means; these clauses compare each
    sample against its baseline counterpart: Q01 ``single_sample_drop`` (rubric
    axes), Q03 ``p95_increase_ms`` (subtitle boundary timing), Q04/Q06
    ``single_sample_increase_pp`` (ASR CER/WER and OCR CER), Q07
    ``fill_iou_per_sample_drop`` (region fill IoU) and
    ``overflow_block_increase_pp`` (overflow block rate). All are hard
    regressions (gate ``fail``).
    """

    baseline_samples = {
        (s["feature"], s["sample_id"], s["quality"]): s
        for s in baseline.get("samples", [])
    }
    failures: list[dict[str, Any]] = []
    for sample in samples:
        if sample.get("status") == "incomplete":
            continue
        base = baseline_samples.get(
            (sample["feature"], sample["sample_id"], sample["quality"])
        )
        if base is None:
            continue
        base_metrics = base.get("metrics", {})
        metrics = sample.get("metrics", {})
        sample_id = f"{sample['feature']}/{sample['sample_id']}/{sample['quality']}"

        # Q01: single-sample rubric axis drop.
        cur_rubric = metrics.get("rubric")
        base_rubric = base_metrics.get("rubric")
        if (
            cur_rubric
            and base_rubric
            and not cur_rubric.get("missing_human")
            and not base_rubric.get("missing_human")
        ):
            threshold = _absolute(
                policy_gate(policy, "Q01")["drift"], "single_sample_drop"
            )
            for axis in _RUBRIC_AXES:
                cur = cur_rubric.get(axis)
                prev = base_rubric.get(axis)
                if (
                    isinstance(cur, (int, float))
                    and isinstance(prev, (int, float))
                    and prev - cur > threshold
                ):
                    failures.append(
                        {
                            "metric": "rubric",
                            "sample": sample_id,
                            "axis": axis,
                            "value": cur,
                            "baseline": prev,
                            "threshold": threshold,
                        }
                    )

        # Q03: sentence-boundary p95 timing increase.
        cur_align = metrics.get("subtitle_alignment")
        base_align = base_metrics.get("subtitle_alignment")
        if cur_align and base_align:
            cur_p95 = cur_align.get("boundary_p95_ms") or 0
            base_p95 = base_align.get("boundary_p95_ms") or 0
            threshold = _absolute(
                policy_gate(policy, "Q03")["drift"], "p95_increase_ms"
            )
            if cur_p95 - base_p95 > threshold:
                failures.append(
                    {
                        "metric": "subtitle_boundary_p95",
                        "sample": sample_id,
                        "value": cur_p95,
                        "baseline": base_p95,
                        "threshold": threshold,
                    }
                )

        # Q04: single-sample ASR CER/WER increase.
        for metric_name, gate_id in (("asr_cer_wer", "Q04"), ("ocr_cer", "Q06")):
            cur = metrics.get(metric_name)
            prev = base_metrics.get(metric_name)
            if (
                cur
                and prev
                and not cur.get("not_applicable")
                and not prev.get("not_applicable")
            ):
                cur_value = cur.get("value")
                prev_value = prev.get("value")
                threshold = _absolute(
                    policy_gate(policy, gate_id)["drift"], "single_sample_increase_pp"
                )
                if (
                    isinstance(cur_value, (int, float))
                    and isinstance(prev_value, (int, float))
                    and cur_value - prev_value > threshold
                ):
                    failures.append(
                        {
                            "metric": metric_name,
                            "sample": sample_id,
                            "value": cur_value,
                            "baseline": prev_value,
                            "threshold": threshold,
                        }
                    )

        # Q07: per-sample region fill IoU drop and overflow block-rate increase.
        cur_fill = metrics.get("fill_iou")
        prev_fill = base_metrics.get("fill_iou")
        if (
            cur_fill
            and prev_fill
            and not cur_fill.get("not_applicable")
            and not prev_fill.get("not_applicable")
        ):
            cur_value = cur_fill.get("value")
            prev_value = prev_fill.get("value")
            threshold = _absolute(
                policy_gate(policy, "Q07")["drift"], "fill_iou_per_sample_drop"
            )
            if (
                isinstance(cur_value, (int, float))
                and isinstance(prev_value, (int, float))
                and prev_value - cur_value > threshold
            ):
                failures.append(
                    {
                        "metric": "fill_iou",
                        "sample": sample_id,
                        "value": cur_value,
                        "baseline": prev_value,
                        "threshold": threshold,
                    }
                )

        cur_overflow = metrics.get("overflow")
        prev_overflow = base_metrics.get("overflow")
        if (
            cur_overflow
            and prev_overflow
            and not cur_overflow.get("not_applicable")
            and not prev_overflow.get("not_applicable")
        ):
            cur_block = cur_overflow.get("block_rate")
            prev_block = prev_overflow.get("block_rate")
            threshold = _absolute(
                policy_gate(policy, "Q07")["drift"], "overflow_block_increase_pp"
            )
            if (
                isinstance(cur_block, (int, float))
                and isinstance(prev_block, (int, float))
                and cur_block - prev_block > threshold
            ):
                failures.append(
                    {
                        "metric": "overflow_block_rate",
                        "sample": sample_id,
                        "value": cur_block,
                        "baseline": prev_block,
                        "threshold": threshold,
                    }
                )

    return failures
