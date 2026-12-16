"""Cue assembly from PTS-sampled, OCR'd frames.

Recognized frames are normalized, karaoke-jittered windows are frozen, and only
text that appears in two consecutive samples becomes a cue, so a fade-in never
emits a half-subtitle and a rapid line still lands on a full cue. Cue time is
taken from PTS (never frame number), and the boundary stays within the accepted
±0.5 second tolerance (docs/design/22-hardsub-ocr.md §3).
"""

from __future__ import annotations

import unicodedata
from collections.abc import Iterable
from dataclasses import dataclass, field

from .sampling import SampledFrame

__all__ = [
    "HardsubCue",
    "KARAOKE_WINDOW_MS",
    "MIN_RUN_FRAMES",
    "assemble_cues",
    "normalize_text",
]

MIN_RUN_FRAMES = 2
KARAOKE_WINDOW_MS = 500


@dataclass(frozen=True, slots=True)
class HardsubCue:
    """One burned-in subtitle cue, timed from PTS."""

    start_ms: int
    end_ms: int
    text: str
    source: str = "hardsub"
    confidence: float = 1.0
    needs_review: bool = False
    lines: tuple[str, ...] = field(default_factory=tuple)

    def to_dict(self) -> dict[str, object]:
        payload: dict[str, object] = {
            "text": self.text,
            "start_ms": self.start_ms,
            "end_ms": self.end_ms,
            "source": self.source,
            "confidence": self.confidence,
            "locator": f"hardsub:v1:{self.start_ms}-{self.end_ms}",
        }
        if self.lines:
            payload["lines"] = list(self.lines)
        if self.needs_review:
            payload["needs_review"] = True
        return payload


def normalize_text(text: str | None) -> str:
    """NFKC-normalize, drop whitespace and punctuation, keep letters/ideographs.

    This is the same normalization the dual-track merge and the subtitle bar use,
    so the same burned-in line OCR'd twice still compares equal.
    """

    normalized = unicodedata.normalize("NFKC", text or "")
    return "".join(char for char in normalized if char.isalnum())


def assemble_cues(
    frames: Iterable[SampledFrame],
    *,
    interval_ms: int = 500,
    min_run: int = MIN_RUN_FRAMES,
    karaoke_window_ms: int = KARAOKE_WINDOW_MS,
) -> tuple[list[HardsubCue], list[str]]:
    """Fold recognized frames into cues; return ``(cues, warnings)``.

    Frames are sorted by PTS. A frame with empty text is a gap, not an error.
    A window of >=3 distinct texts within ``karaoke_window_ms`` is frozen (the
    line is unstable) and contributes a warning instead of a half-cue. Only a
    run of at least ``min_run`` consecutive equal texts becomes a cue.
    """

    ordered = sorted(
        (frame for frame in frames if frame.text and normalize_text(frame.text)),
        key=lambda frame: frame.pts_ms,
    )
    if not ordered:
        return [], []

    unstable = _karaoke_unstable(ordered, karaoke_window_ms)
    warnings: list[str] = []
    if unstable:
        warnings.append(
            f"hardsub: {len(unstable)} sample(s) frozen as an unstable karaoke line"
        )
    stable = [frame for frame in ordered if frame.pts_ms not in unstable]

    cues: list[HardsubCue] = []
    for run in _group_runs(stable, interval_ms):
        if len(run) < min_run:
            continue
        start_ms = run[0].pts_ms
        end_ms = run[-1].pts_ms + interval_ms
        confidence = sum(frame.confidence for frame in run) / len(run)
        cues.append(
            HardsubCue(
                start_ms=start_ms,
                end_ms=end_ms,
                text=(run[0].text or "").strip(),
                confidence=round(confidence, 3),
                needs_review=confidence < 0.6,
            )
        )
    return cues, warnings


def _group_runs(frames: list[SampledFrame], interval_ms: int) -> list[list[SampledFrame]]:
    runs: list[list[SampledFrame]] = []
    current: list[SampledFrame] = []
    for frame in frames:
        if (
            current
            and frame.pts_ms - current[-1].pts_ms <= interval_ms
            and normalize_text(current[-1].text) == normalize_text(frame.text)
        ):
            current.append(frame)
        else:
            if current:
                runs.append(current)
            current = [frame]
    if current:
        runs.append(current)
    return runs


def _karaoke_unstable(frames: list[SampledFrame], window_ms: int) -> set[int]:
    """Return the PTS of every frame inside a >=3-distinct-text window."""

    unstable: set[int] = set()
    length = len(frames)
    start = 0
    while start < length:
        end = start
        texts: set[str] = set()
        while end < length and frames[end].pts_ms - frames[start].pts_ms <= window_ms:
            texts.add(normalize_text(frames[end].text))
            end += 1
        if len(texts) >= 3:
            unstable.update(frame.pts_ms for frame in frames[start:end])
        start += 1
    return unstable
