"""Human three-axis rubric aggregation (Q01).

Faithfulness/fluency/terminology are 1-5 integers from ``human.jsonl``. A sample's
axis score is the mean of its records; the feature score is the equal-weight mean
of sample scores. Critical defects are counted from the ``defects`` list. The
metric never substitutes a model score for a missing human record.
"""

from __future__ import annotations

from typing import Any

__all__ = ["axis_means", "rubric_metrics"]

AXES = ("adequacy", "fluency", "terminology")


def axis_means(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Aggregate one sample's human records into axis means + critical count."""

    means: dict[str, float | None] = {}
    for axis in AXES:
        values = [r[axis] for r in records if isinstance(r.get(axis), (int, float))]
        means[axis] = sum(values) / len(values) if values else None
    critical = sum(
        1
        for r in records
        for defect in r.get("defects", [])
        if defect.get("severity") == "critical"
    )
    return {
        "adequacy": means["adequacy"],
        "fluency": means["fluency"],
        "terminology": means["terminology"],
        "critical": critical,
        "record_count": len(records),
    }


def rubric_metrics(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Compute one sample's rubric projection from its human records."""

    aggregated = axis_means(records)
    missing = [a for a in AXES if aggregated[a] is None]
    if missing or not records:
        return {
            "metric": "rubric",
            "value": None,
            "missing_human": True,
            "missing_axes": missing,
            "critical": aggregated["critical"],
            "record_count": len(records),
        }
    present = [aggregated[a] for a in AXES if aggregated[a] is not None]
    value = sum(present) / len(present) if present else None
    return {
        "metric": "rubric",
        "value": value,
        "adequacy": aggregated["adequacy"],
        "fluency": aggregated["fluency"],
        "terminology": aggregated["terminology"],
        "critical": aggregated["critical"],
        "record_count": len(records),
    }
