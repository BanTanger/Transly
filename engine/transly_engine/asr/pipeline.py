"""ASR pipeline orchestration: normalize, VAD, transcribe, resume.

The pipeline owns the order of operations and every classification decision. A
missing model is a pause (``MissingModelError``), a missing inference runtime is
a ``DependencyError``, and an undecodable media file is rejected before any
transcription. A resumed run re-runs VAD deterministically and only emits chunks
at or after the committed boundary, so an already committed chunk can never be
re-emitted (no duplicate sentence).
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from .normalize import normalize_media
from .transcribe import Transcription, adapter_for, run_transcribe
from .vad import SpeechChunk, run_vad

__all__ = [
    "AsrRun",
    "OVERLAP_MS",
    "SpeechChunk",
    "Transcription",
    "adapter_for",
    "run_transcribe_stage",
    "run_vad_stage",
]

# A resumed run re-examines this much audio before the committed boundary so a
# sentence that spans the boundary is still detected; the dedup filter below
# drops any chunk already committed.
OVERLAP_MS = 500


def _resume_chunks(chunks: list[SpeechChunk], resume_from_ms: int) -> list[SpeechChunk]:
    """Drop chunks already committed; a chunk at the boundary is re-emitted once.

    The locator is derived from the absolute source time, so a chunk can only be
    committed once. Re-running VAD from ``resume_from_ms - OVERLAP_MS`` still
    yields the same deterministic chunks; the filter removes every chunk that
    starts before the committed boundary.
    """

    return [chunk for chunk in chunks if chunk.start_ms >= resume_from_ms]


@dataclass(frozen=True, slots=True)
class AsrRun:
    """One configured ASR pipeline over a granted models root."""

    model_assets: object
    fixture_dir: Path | None = None


def run_vad_stage(
    run: AsrRun,
    media_path: Path,
    *,
    resume_from_ms: int = 0,
) -> dict[str, object]:
    """Normalize and VAD one media file, returning the chunk boundaries.

    The returned payload carries no cues; the chunk list is written to the
    workspace artifact by the registration so the next stage can observe it.
    """

    normalized = normalize_media(media_path)
    chunks = run_vad(normalized, run.model_assets, media_path, run.fixture_dir)
    chunks = _resume_chunks(chunks, resume_from_ms)
    return {
        "cues": [],
        "chunks": [
            {"start_ms": chunk.start_ms, "end_ms": chunk.end_ms, "locator": chunk.locator}
            for chunk in chunks
        ],
    }


def run_transcribe_stage(
    run: AsrRun,
    media_path: Path,
    source_lang: str,
    *,
    resume_from_ms: int = 0,
) -> dict[str, object]:
    """Normalize, VAD and transcribe one media file into ordered cues."""

    normalized = normalize_media(media_path)
    chunks = run_vad(normalized, run.model_assets, media_path, run.fixture_dir)
    chunks = _resume_chunks(chunks, resume_from_ms)
    transcriptions: list[Transcription] = run_transcribe(
        normalized,
        chunks,
        run.model_assets,
        media_path,
        run.fixture_dir,
        source_lang,
    )
    return {"cues": [transcription.to_dict() for transcription in transcriptions]}
