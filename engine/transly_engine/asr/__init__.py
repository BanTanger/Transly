"""ASR capability: controlled normalization, Silero VAD and language-routed
SenseVoice CPU / turbo platform transcription.

The package resolves model assets granted by the runtime (never downloads),
rejects undecodable media before transcription, routes zh/yue to SenseVoice CPU
and every other language to the installed turbo variant, and emits cues with
absolute source time and a stable chunk locator. Real weights are not
redistributed, so the real-inference paths are complete but unverifiable in this
worktree; the synthetic VAD/transcription seam exercises the full normalization,
routing, silence and resume pipeline deterministically.
"""

from __future__ import annotations

from .errors import (
    AsrError,
    DependencyError,
    EmptyMediaError,
    MissingModelError,
    NoAudioTrackError,
    UnsupportedMediaError,
)
from .model_assets import ModelAssets, resolve_model_assets
from .normalize import NormalizedAudio, normalize_media, sidecar_subtitle
from .pipeline import AsrRun, OVERLAP_MS, run_transcribe_stage, run_vad_stage
from .transcribe import SENSEVOICE, TURBO, Transcription, adapter_for
from .vad import SpeechChunk

__all__ = [
    "AsrError",
    "AsrRun",
    "DependencyError",
    "EmptyMediaError",
    "MissingModelError",
    "ModelAssets",
    "NoAudioTrackError",
    "NormalizedAudio",
    "OVERLAP_MS",
    "SENSEVOICE",
    "SpeechChunk",
    "TURBO",
    "Transcription",
    "UnsupportedMediaError",
    "adapter_for",
    "normalize_media",
    "resolve_model_assets",
    "run_transcribe_stage",
    "run_vad_stage",
    "sidecar_subtitle",
]
