"""Request-only auto-suggest for the burned-in subtitle region (T35).

The user-drawn box is the primary path. The auto-suggest is an optional helper:
it only runs when the user explicitly requests a suggestion, it clusters the
detected text boxes in the bottom 45% band into candidate regions, and the
candidates must be confirmed by the user before any frame is sampled for
recognition. Nothing in the automatic pipeline calls this, and nothing here
writes the confirmed-region manifest, so a suggestion can never enable a region
by itself (docs/design/22-hardsub-ocr.md §2).
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass

from .region import Region
from .sampling import SampledFrame

__all__ = [
    "BAND_Y0",
    "MIN_SUGGEST_COVERAGE",
    "SuggestedRegion",
    "suggest_regions",
]

# The bottom 45% band where burned-in subtitles sit (docs/design/22-hardsub-ocr.md §2).
BAND_Y0 = 0.55
# A cluster must cover at least 30% of the text-bearing frames to be a candidate.
MIN_SUGGEST_COVERAGE = 0.3
# Center proximity thresholds (normalized coordinates) for two boxes to cluster.
_CENTER_DX = 0.1
_CENTER_DY = 0.05


@dataclass(frozen=True, slots=True)
class SuggestedRegion:
    """One candidate subtitle region with its text-frame coverage."""

    x0: float
    y0: float
    x1: float
    y1: float
    coverage: float

    @property
    def region(self) -> Region:
        return Region(self.x0, self.y0, self.x1, self.y1)

    def to_dict(self) -> dict[str, object]:
        return {
            "x0": self.x0,
            "y0": self.y0,
            "x1": self.x1,
            "y1": self.y1,
            "coverage": round(self.coverage, 3),
        }


def suggest_regions(
    frames: Iterable[SampledFrame],
    *,
    min_coverage: float = MIN_SUGGEST_COVERAGE,
    band_y0: float = BAND_Y0,
) -> list[SuggestedRegion]:
    """Cluster the detected text boxes into candidate regions, best coverage first.

    Frames without a detection box (no text found) are dropped; a box outside
    the bottom band is ignored. Two boxes join one cluster when they overlap or
    their centers are close, and a cluster's candidate region is the bounding
    box of its members. Only clusters covering at least ``min_coverage`` of the
    text-bearing frames become candidates.
    """

    boxes = [frame.box for frame in frames if frame.box is not None]
    if not boxes:
        return []
    in_band = [box for box in boxes if box[1] >= band_y0 and box[3] <= 1.0]
    if not in_band:
        return []
    total = len(in_band)
    candidates: list[SuggestedRegion] = []
    for cluster in _cluster(in_band):
        x0, y0, x1, y1 = _bounding_box(cluster)
        coverage = len(cluster) / total
        if coverage >= min_coverage:
            candidates.append(SuggestedRegion(x0, y0, x1, y1, coverage))
    candidates.sort(key=lambda candidate: candidate.coverage, reverse=True)
    return candidates


def _cluster(boxes: list[tuple[float, float, float, float]]) -> list[list[tuple[float, float, float, float]]]:
    """Greedily group boxes that overlap or sit close together."""

    clusters: list[list[tuple[float, float, float, float]]] = []
    for box in sorted(boxes, key=lambda box: (box[1], box[0])):
        for cluster in clusters:
            if any(_close(box, other) for other in cluster):
                cluster.append(box)
                break
        else:
            clusters.append([box])
    return clusters


def _close(
    a: tuple[float, float, float, float],
    b: tuple[float, float, float, float],
) -> bool:
    overlap_x = min(a[2], b[2]) - max(a[0], b[0])
    overlap_y = min(a[3], b[3]) - max(a[1], b[1])
    if overlap_x > 0.0 and overlap_y > 0.0:
        return True
    center_a = ((a[0] + a[2]) / 2.0, (a[1] + a[3]) / 2.0)
    center_b = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)
    return (
        abs(center_a[0] - center_b[0]) <= _CENTER_DX
        and abs(center_a[1] - center_b[1]) <= _CENTER_DY
    )


def _bounding_box(
    cluster: list[tuple[float, float, float, float]],
) -> tuple[float, float, float, float]:
    return (
        min(box[0] for box in cluster),
        min(box[1] for box in cluster),
        max(box[2] for box in cluster),
        max(box[3] for box in cluster),
    )
