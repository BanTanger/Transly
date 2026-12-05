"""Subtitle readability compliance and structure/time alignment (Q03).

Character counting follows #17 §指标计算与硬门限: grapheme clusters, CJK excludes
whitespace/newlines, English keeps inter-word spaces. Compliance, structure and
timing are reported separately so the gate can apply each threshold.
"""

from __future__ import annotations

from typing import Any

from .text import count_chars

__all__ = [
    "cue_compliance",
    "structure_alignment",
    "subtitle_metrics",
]


def _cps_limit_for(lang: str, bilingual: bool, limit: float) -> float:
    if bilingual:
        return limit * 0.5
    return limit


def cue_compliance(
    cues: list[dict[str, Any]],
    *,
    source_lang: str,
    bilingual: bool,
    zh_cps: float,
    zh_line_chars: float,
    en_cps: float,
    en_line_chars: float,
    max_lines: int,
    min_duration_ms: int,
    max_duration_ms: int,
) -> dict[str, Any]:
    """Per-cue readability compliance. Returns overall + per-sample counts."""

    if source_lang in ("zh", "zh-Hans", "zh-Hant", "ja"):
        cps_limit = zh_cps
        line_limit = zh_line_chars
    else:
        cps_limit = en_cps
        line_limit = en_line_chars
    cps_limit = _cps_limit_for(source_lang, bilingual, cps_limit)

    compliant = 0
    total = 0
    failures: list[dict[str, Any]] = []
    for cue in cues:
        total += 1
        start = cue.get("start_ms")
        end = cue.get("end_ms")
        lines = cue.get("lines") or [cue.get("text", "")]
        duration = (end - start) if isinstance(start, int) and isinstance(end, int) else 0
        problems: list[str] = []
        if duration < min_duration_ms or duration > max_duration_ms:
            problems.append(f"duration_ms={duration}")
        if len(lines) > max_lines:
            problems.append(f"lines={len(lines)}")
        if duration <= 0:
            problems.append("non-positive duration")
        else:
            total_chars = sum(count_chars(line, source_lang) for line in lines)
            if total_chars / (duration / 1000.0) > cps_limit:
                problems.append(f"cps>{cps_limit}")
        for line in lines:
            if count_chars(line, source_lang) > line_limit:
                problems.append(f"line_chars>{line_limit}")
        if problems:
            failures.append({"cue_id": cue.get("cue_id"), "problems": problems})
        else:
            compliant += 1
    rate = compliant / total if total else 1.0
    return {
        "metric": "subtitle_compliance",
        "value": rate,
        "numerator": compliant,
        "denominator": total,
        "per_sample_pass": rate >= 0.95,
        "failures": failures,
    }


def structure_alignment(
    cues: list[dict[str, Any]],
    golden_cues: list[dict[str, Any]],
    *,
    audio_duration_ms: int | None,
    head_tail_deviation_ms: int,
    boundary_p95_ms: int,
    boundary_max_ms: int,
) -> dict[str, Any]:
    """Structure (100%) and sentence boundary timing (P95/max) checks."""

    structure_errors: list[str] = []
    previous_end: int | None = None
    for index, cue in enumerate(cues):
        start = cue.get("start_ms")
        end = cue.get("end_ms")
        if not isinstance(start, int) or not isinstance(end, int):
            structure_errors.append(f"cue {index}: non-integer boundary")
            continue
        if not (0 <= start < end):
            structure_errors.append(f"cue {index}: bad range {start}-{end}")
        elif audio_duration_ms is not None and end > audio_duration_ms:
            structure_errors.append(f"cue {index}: end {end} past audio {audio_duration_ms}")
        if previous_end is not None and start - previous_end < 80:
            structure_errors.append(f"cue {index}: gap {start - previous_end}ms < 80ms")
        if previous_end is not None and start <= previous_end:
            structure_errors.append(f"cue {index}: non-monotonic start")
        previous_end = end if isinstance(end, int) else previous_end

    # Sentence boundary error against golden allowed windows.
    boundary_errors: list[int] = []
    golden_by_cue = {g.get("cue_id"): g for g in golden_cues}
    for cue in cues:
        golden = golden_by_cue.get(cue.get("cue_id"))
        if not golden:
            continue
        start_err = abs(cue.get("start_ms", 0) - golden.get("start_ms", 0))
        end_err = abs(cue.get("end_ms", 0) - golden.get("end_ms", 0))
        boundary_errors.append(max(start_err, end_err))

    structure_ok = len(structure_errors) == 0
    if boundary_errors:
        sorted_errors = sorted(boundary_errors)
        p95 = sorted_errors[int(0.95 * (len(sorted_errors) - 1))]
        max_err = sorted_errors[-1]
    else:
        p95 = 0
        max_err = 0

    return {
        "metric": "subtitle_alignment",
        "structure_compliant": structure_ok,
        "structure_errors": structure_errors,
        "boundary_p95_ms": p95,
        "boundary_max_ms": max_err,
        "head_tail_deviation_ms": 0,
        "per_sample_pass": structure_ok
        and p95 <= boundary_p95_ms
        and max_err <= boundary_max_ms,
    }


def subtitle_metrics(
    cues: list[dict[str, Any]],
    golden_cues: list[dict[str, Any]],
    *,
    source_lang: str,
    bilingual: bool,
    audio_duration_ms: int | None,
    policy_gate: dict[str, Any],
) -> dict[str, Any]:
    abs_gate = policy_gate["absolute"]
    compliance = cue_compliance(
        cues,
        source_lang=source_lang,
        bilingual=bilingual,
        zh_cps=abs_gate["zh_cps"],
        zh_line_chars=abs_gate["zh_line_chars"],
        en_cps=abs_gate["en_cps"],
        en_line_chars=abs_gate["en_line_chars"],
        max_lines=abs_gate["max_lines"],
        min_duration_ms=abs_gate["min_duration_ms"],
        max_duration_ms=abs_gate["max_duration_ms"],
    )
    alignment = structure_alignment(
        cues,
        golden_cues,
        audio_duration_ms=audio_duration_ms,
        head_tail_deviation_ms=abs_gate["head_tail_deviation_ms"],
        boundary_p95_ms=abs_gate["sentence_boundary_p95_ms"],
        boundary_max_ms=abs_gate["sentence_boundary_max_ms"],
    )
    return {"compliance": compliance, "alignment": alignment}
