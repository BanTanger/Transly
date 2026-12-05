"""COMET metric stub (uncalibrated).

COMET requires a fixed checkpoint, model hash, package version and precision that
are not available in this repository (the ja→zh calibration corpus and the metric
weights are absent). The policy records ``calibrated: false``, so :func:`comet_metric`
always returns an uncalibrated appendix entry and never gates a release. It also
never runs while a translation process holds the GPU lease: it is invoked by the
run orchestrator only after translation has released the lease.
"""

from __future__ import annotations

from typing import Any

__all__ = ["comet_metric", "comet_is_calibrated"]


def comet_is_calibrated(policy: dict[str, Any]) -> bool:
    return bool((policy.get("comet") or {}).get("calibrated", False))


def comet_metric(
    hypothesis: str,
    references: list[str],
    *,
    policy: dict[str, Any],
) -> dict[str, Any]:
    """Return an uncalibrated COMET entry. No inference is performed."""

    calibrated = comet_is_calibrated(policy)
    if not calibrated:
        return {
            "metric": "comet",
            "value": None,
            "calibrated": False,
            "not_applicable": True,
            "not_applicable_reason": (
                "COMET checkpoint/weights unavailable; ja→zh calibration absent"
            ),
            "checkpoint": (policy.get("comet") or {}).get("checkpoint"),
        }
    # A calibrated checkpoint would score here and return the raw 0-1 score.
    # This branch is unreachable until calibration data is added to the policy.
    return {
        "metric": "comet",
        "value": None,
        "calibrated": True,
        "not_applicable": True,
        "not_applicable_reason": "calibrated COMET scoring not yet implemented",
    }
