"""Delivered ASR routes for the `audio` pipeline.

`vad` and `transcribe` run the real Python ASR adapter. The granted media path
and source language travel through the closed ``AsrUnit`` payload; the engine
normalizes the media, runs Silero VAD and the language-routed adapter (zh/yue to
SenseVoice CPU, everything else to the installed turbo variant) and returns the
transcribed cues with absolute source time and a stable chunk locator. A missing
model, a missing inference runtime or an undecodable media file is a classified
``CapabilityUnavailable`` (never a fabricated cue); the ``resume_from_ms``
boundary drops every already committed chunk so a resumed run never duplicates a
sentence.

The synthetic VAD/transcription seam is enabled only by the explicit
``--test-fixtures`` engine argument this driver passes; nothing here calls the
adapter directly, so a missing or duplicate route surfaces as a classified
failure instead of a fabricated success. Real SenseVoice/turbo weights are not
redistributed, so real transcription is exercised only through the failure
paths and the synthetic fixture seam.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.asr import (
    AsrRun,
    DependencyError,
    MissingModelError,
    UnsupportedMediaError,
    resolve_model_assets,
    run_transcribe_stage,
    run_vad_stage,
)
from transly_engine.asr.fixtures import test_fixtures_dir
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable

__all__ = ["ROUTES", "transcribe", "vad"]


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _resolve(context: Any) -> tuple[Path, str, int]:
    """Resolve the granted media path, source language and resume boundary.

    The media path and language arrive through the closed ``AsrUnit`` stage
    payload (the Rust host resolved the path from the per-Job file grant); a
    missing path is a classified ``CapabilityUnavailable``, never a fallback to
    process env.
    """

    payload = getattr(context, "payload", None)
    if not isinstance(payload, Mapping):
        raise CapabilityUnavailable("ASR media path is not granted by the runtime")
    media_path = payload.get("media_path")
    source_lang = payload.get("source_lang")
    resume_from_ms = payload.get("resume_from_ms", 0)
    if not media_path or not isinstance(media_path, str):
        raise CapabilityUnavailable("ASR media path is not granted by the runtime")
    if not source_lang or not isinstance(source_lang, str):
        raise CapabilityUnavailable("ASR source language is not granted by the runtime")
    resume = resume_from_ms if isinstance(resume_from_ms, int) else 0
    return Path(media_path), source_lang, resume


def _asr_run() -> AsrRun:
    root = _env("TRANSLY_MODEL_ASSETS")
    return AsrRun(
        model_assets=resolve_model_assets(Path(root) if root else Path(".")),
        fixture_dir=test_fixtures_dir(),
    )


def _write_result(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _env("TRANSLY_WORKSPACE")
    if not workspace:
        return
    directory = Path(workspace)
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def _dependency_domain_code(dependency: str) -> str:
    return {
        "ffmpeg": "RT_MISSING_FFMPEG",
        "ffprobe": "RT_MISSING_FFPROBE",
        "faster-whisper": "RT_MISSING_FASTER_WHISPER",
        "sherpa-onnx": "RT_MISSING_SHERPA_ONNX",
        "whisper-cli": "RT_MISSING_WHISPER_CLI",
    }.get(dependency, "RT_MISSING_RUNTIME")


def _missing_model_domain_code(model_id: str) -> str:
    return {
        "silero-vad-onnx": "RT_MISSING_SILERO_VAD_ONNX",
        "silero-vad-ggml": "RT_MISSING_SILERO_VAD_GGML",
        "sensevoice-small-int8": "RT_MISSING_SENSEVOICE",
        "whisper-turbo-ct2": "RT_MISSING_WHISPER_TURBO_CT2",
        "whisper-turbo-ggml": "RT_MISSING_WHISPER_TURBO_GGML",
    }.get(model_id, "RT_MISSING_MODEL")


def _asr_failure(error: Exception) -> None:
    """Raise CapabilityFailure with RT_* so Job.error keeps a named message_key."""
    if isinstance(error, MissingModelError):
        raise CapabilityFailure(
            _missing_model_domain_code(error.model_id),
            detail=error.model_id,
            retryable=True,
        ) from error
    if isinstance(error, DependencyError):
        raise CapabilityFailure(
            _dependency_domain_code(error.dependency),
            detail=error.dependency,
            retryable=False,
        ) from error
    raise CapabilityUnavailable(str(error)) from error


def vad(context: Any) -> Mapping[str, Any]:
    """Normalize and VAD one media file, persisting the chunk boundaries."""

    media_path, _source_lang, resume_from_ms = _resolve(context)
    try:
        result = run_vad_stage(
            _asr_run(), media_path, resume_from_ms=resume_from_ms
        )
    except (MissingModelError, DependencyError, UnsupportedMediaError) as error:
        _asr_failure(error)
    _write_result(context, "vad", {"chunks": result["chunks"]})
    return {"cues": []}


def transcribe(context: Any) -> Mapping[str, Any]:
    """Normalize, VAD and transcribe one media file into ordered cues."""

    media_path, source_lang, resume_from_ms = _resolve(context)
    try:
        result = run_transcribe_stage(
            _asr_run(),
            media_path,
            source_lang,
            resume_from_ms=resume_from_ms,
        )
    except (MissingModelError, DependencyError, UnsupportedMediaError) as error:
        _asr_failure(error)
    _write_result(context, "transcribe", {"cues": result["cues"]})
    return {"cues": result["cues"]}


ROUTES = (
    Route(
        pipeline="audio",
        stage="vad",
        input_subtype="audio",
        output_format="none",
        handler=vad,
    ),
    Route(
        pipeline="audio",
        stage="transcribe",
        input_subtype="audio",
        output_format="none",
        handler=transcribe,
    ),
)
