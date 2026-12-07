"""Delivered ASR routes for the `speech` pipeline.

A recording never starts inference; only after the user stops and the WAV is
enqueued as a `job_temp` Asset does the Job reach `vad`/`transcribe`. These
stages run the exact adapter the `audio` pipeline uses, so they delegate to
:mod:`transly_engine.pipelines.registrations.asr` and differ only in the
``pipeline="speech"`` key. No ``partial`` events exist: the adapter commits
complete cues keyed by absolute millisecond and a stable locator.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from transly_engine.pipelines.registrations import asr as _asr
from transly_engine.pipelines.registry import Route

__all__ = ["ROUTES", "transcribe", "vad"]


def vad(context: Any) -> Mapping[str, Any]:
    return _asr.vad(context)


def transcribe(context: Any) -> Mapping[str, Any]:
    return _asr.transcribe(context)


ROUTES = (
    Route(
        pipeline="speech",
        stage="vad",
        input_subtype="audio",
        output_format="none",
        handler=vad,
    ),
    Route(
        pipeline="speech",
        stage="transcribe",
        input_subtype="audio",
        output_format="none",
        handler=transcribe,
    ),
)
