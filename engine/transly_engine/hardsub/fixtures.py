"""Fixture seam for the hardsub pipeline (T35).

Real ffmpeg extraction and real OCR weights are unavailable in this PR, so the
developer driver and the unit tests route frame sampling and per-frame
recognition through a local fixture directory: one JSON sidecar per media stem
carries the sampled frames' PTS, precomputed 32x8 difference hashes and the
already-recognized text. Nothing here is reachable in a product engine; the seam
is enabled only by the explicit ``--test-fixtures <dir>`` engine argument.
"""

from __future__ import annotations

import json
from pathlib import Path

from .sampling import SampledFrame

__all__ = [
    "HardsubFixtureStore",
    "configure_test_fixtures",
    "test_fixtures_dir",
]

_TEST_FIXTURES_DIR: Path | None = None


def configure_test_fixtures(directory: Path | str | None) -> None:
    """Set (or clear) the fixture directory for the synthetic hardsub seam."""

    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    """The configured fixture directory, or ``None`` in a product engine."""

    return _TEST_FIXTURES_DIR


class HardsubFixtureStore:
    """Read sampled frames and recognized text from a fixture directory."""

    def __init__(self, root: Path) -> None:
        self.root = root

    def frames(self, media_stem: str) -> list[SampledFrame]:
        """Return the sampled frames for one media stem, in PTS order."""

        path = self.root / "media" / f"{media_stem}.hardsub.json"
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
            raise ValueError(f"hardsub fixture {path.name} unreadable") from error
        if not isinstance(data, dict):
            raise ValueError(f"hardsub fixture {path.name} must be an object")
        entries = data.get("frames")
        if not isinstance(entries, list):
            raise ValueError(f"hardsub fixture {path.name} has no frames")
        frames: list[SampledFrame] = []
        for entry in entries:
            if not isinstance(entry, dict):
                continue
            pts_ms = entry.get("pts_ms")
            dhash = entry.get("dhash")
            if not isinstance(pts_ms, int) or not isinstance(dhash, int):
                raise ValueError(f"hardsub fixture {path.name} frame needs int pts_ms and dhash")
            text = entry.get("text")
            confidence = entry.get("confidence", 1.0)
            box = entry.get("box")
            frames.append(
                SampledFrame(
                    pts_ms=pts_ms,
                    dhash=dhash,
                    text=text if isinstance(text, str) else None,
                    confidence=float(confidence),
                    box=tuple(float(value) for value in box)
                    if isinstance(box, list) and len(box) == 4
                    else None,
                )
            )
        frames.sort(key=lambda frame: frame.pts_ms)
        return frames
