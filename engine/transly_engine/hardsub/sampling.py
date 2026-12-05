"""PTS-based frame sampling and difference-hash dedup.

Time is taken from presentation timestamps (PTS), never "frame number divided by
fps": a repackaged source's frame numbers drift, but its PTS stays anchored to
wall time. The schedule targets 2 frames per second and bumps to 3 for short
lines (rapid dialogue); a 32x8 difference hash within ``MAX_SKIP_HAMMING`` bits
of the previous frame is skipped before OCR (docs/design/22-hardsub-ocr.md §3).
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass

from .dhash import MAX_SKIP_HAMMING, hamming_distance

__all__ = [
    "DEFAULT_FPS",
    "RAPID_FPS",
    "SampledFrame",
    "dedupe_frames",
    "sample_schedule",
]

DEFAULT_FPS = 2
RAPID_FPS = 3


@dataclass(frozen=True, slots=True)
class SampledFrame:
    """One in-memory frame with its PTS and precomputed difference hash."""

    pts_ms: int
    dhash: int
    # Optional already-recognized text (fixture seam) or raw bytes (real path).
    text: str | None = None
    confidence: float = 1.0
    # Optional normalized detection box (x0, y0, x1, y1) from the OCR detection
    # part; the auto-suggest clusters these, the cue assembly never reads them.
    box: tuple[float, float, float, float] | None = None


def sample_schedule(duration_ms: int, fps: int = DEFAULT_FPS) -> list[int]:
    """Return the ascending PTS samples for one media item at ``fps``.

    The first sample sits at half a step so a subtitle that opens on a frame
    boundary is still captured; the last sample is clamped inside the duration.
    """

    if duration_ms <= 0:
        return []
    step_ms = round(1000.0 / fps)
    samples: list[int] = []
    pts = step_ms // 2
    while pts < duration_ms:
        samples.append(pts)
        pts += step_ms
    return samples


def dedupe_frames(
    frames: Iterable[SampledFrame], *, max_hamming: int = MAX_SKIP_HAMMING
) -> list[SampledFrame]:
    """Drop a frame whose hash is within ``max_hamming`` of the last kept frame.

    Comparing against the last kept frame (not the stream neighbour) makes a
    slow fade-in accumulate until the subtitle is fully visible, then surface as
    one change instead of a long chain of sub-threshold steps; a rapid change
    surfaces immediately. The first frame is always kept.
    """

    kept: list[SampledFrame] = []
    previous: SampledFrame | None = None
    for frame in frames:
        if previous is not None and hamming_distance(previous.dhash, frame.dhash) <= max_hamming:
            continue
        kept.append(frame)
        previous = frame
    return kept
