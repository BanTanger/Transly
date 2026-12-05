"""Webpage body precision/recall/F1 and DOM order (Q05).

The frozen DOM position algorithm from #17 is approximated with a monotone
character-level longest-common-subsequence alignment over the ordered body text,
so a duplicated passage counts as extra FP, a missing tail counts as FN, and a
reversed body passage counts as an order inversion. Boilerplate units are
excluded from the golden body text before alignment.
"""

from __future__ import annotations

from typing import Any

from .text import normalize_ocr

__all__ = ["web_prf1", "web_metrics"]


def _lcs_length(a: str, b: str) -> int:
    """Length of a longest common subsequence (characters)."""

    previous = [0] * (len(b) + 1)
    for char in a:
        current = [0] * (len(b) + 1)
        for j in range(1, len(b) + 1):
            current[j] = (
                previous[j - 1] + 1 if char == b[j - 1] else max(previous[j], current[j - 1])
            )
        previous = current
    return previous[len(b)]


def _body_units(units: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [u for u in units if u.get("label", "body") == "body"]


def web_prf1(
    actual_units: list[dict[str, Any]],
    golden_units: list[dict[str, Any]],
) -> dict[str, Any]:
    """Char-level body precision/recall/F1 plus order-inversion count."""

    golden_body = _body_units(golden_units)
    actual_body = _body_units(actual_units)
    golden_text = normalize_ocr("".join(u.get("source_text", "") for u in golden_body))
    actual_text = normalize_ocr("".join(u.get("text", u.get("source_text", "")) for u in actual_body))

    tp = _lcs_length(actual_text, golden_text)
    fp = len(actual_text) - tp
    fn = len(golden_text) - tp
    precision = tp / len(actual_text) if actual_text else 0.0
    recall = tp / len(golden_text) if golden_text else 0.0
    f1 = (2 * precision * recall / (precision + recall)) if (precision + recall) else 0.0

    # Order inversions: golden body ordinal sequence projected onto actual order.
    inversions = 0
    golden_by_id = {u.get("unit_id"): u for u in golden_body if u.get("unit_id")}
    actual_order = [
        u.get("unit_id")
        for u in actual_body
        if u.get("unit_id") in golden_by_id
    ]
    for i in range(len(actual_order)):
        for j in range(i + 1, len(actual_order)):
            gi = golden_by_id[actual_order[i]].get("ordinal", i)
            gj = golden_by_id[actual_order[j]].get("ordinal", j)
            if gi > gj:
                inversions += 1

    return {
        "metric": "web_pr",
        "value": f1,
        "precision": precision,
        "recall": recall,
        "f1": f1,
        "true_positive": tp,
        "false_positive": fp,
        "false_negative": fn,
        "order_inversions": inversions,
        "per_page_pass": precision >= 0.90 and recall >= 0.90,
    }


def web_metrics(
    actual_units: list[dict[str, Any]],
    golden_units: list[dict[str, Any]],
) -> dict[str, Any]:
    return web_prf1(actual_units, golden_units)
