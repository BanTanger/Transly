"""Proper-noun consistency and forced-term hit rate (Q02).

The unique proper-noun set ``U`` is the golden ``glossary_terms`` (human-labelled;
NER output is never used). A term is consistent when every occurrence of its
``source`` in the extracted source text has a non-empty aligned translation that
carries one of its ``allowed_targets`` (or ``preferred_target``), and every
occurrence resolves to a single canonical form. Omission counts as failure.
"""

from __future__ import annotations

from typing import Any

__all__ = ["proper_noun_metrics"]


def _segment_translation(segment: dict[str, Any]) -> str | None:
    translations = segment.get("translations") or []
    if translations:
        return translations[-1]
    text = segment.get("text")
    if isinstance(text, str) and text:
        return text
    return None


def proper_noun_metrics(
    actual_segments: list[dict[str, Any]],
    glossary_terms: list[dict[str, Any]],
) -> dict[str, Any]:
    """Return (consistency rate, forced-term hit rate)."""

    if not glossary_terms:
        return {
            "metric": "proper_noun",
            "value": None,
            "not_applicable": True,
            "not_applicable_reason": "no proper nouns in sample",
        }

    consistent = 0
    forced_total = 0
    forced_hits = 0
    details: list[dict[str, Any]] = []
    for term in glossary_terms:
        source = term.get("source", "")
        preferred = term.get("preferred_target")
        allowed = set(term.get("allowed_targets") or [])
        if preferred:
            allowed.add(preferred)
        if not source or not allowed:
            continue

        occurrences = 0
        forms: set[str] = set()
        omitted = False
        mismatched = False
        for segment in actual_segments:
            count = (segment.get("source_text") or "").count(source)
            if count == 0:
                continue
            occurrences += count
            translation = _segment_translation(segment)
            if not translation:
                omitted = True
                continue
            matched_form = next((a for a in allowed if a in translation), None)
            if matched_form is None:
                mismatched = True
            else:
                forms.add(matched_form)

        if preferred is not None:
            forced_total += 1
            if occurrences and not omitted and not mismatched and len(forms) <= 1:
                forced_hits += 1

        ok = occurrences > 0 and not omitted and not mismatched and len(forms) <= 1
        if ok:
            consistent += 1
        details.append(
            {
                "term_id": term.get("term_id"),
                "source": source,
                "occurrences": occurrences,
                "omitted": omitted,
                "mismatched": mismatched,
                "forms": sorted(forms),
                "consistent": ok,
            }
        )

    denominator = len(glossary_terms)
    rate = consistent / denominator if denominator else 0.0
    forced_rate = forced_hits / forced_total if forced_total else 1.0
    return {
        "metric": "proper_noun",
        "value": rate,
        "numerator": consistent,
        "denominator": denominator,
        "forced_term_hit_rate": forced_rate,
        "forced_term_hits": forced_hits,
        "forced_term_total": forced_total,
        "details": details,
    }
