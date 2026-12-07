"""Classified ASR failures.

``MissingModelError`` is the ``MODEL_UNAVAILABLE`` pause from
``docs/design/16-model-manager.md``: when a required SenseVoice/turbo or Silero
weight is absent from the granted asset directory, the adapter refuses to invent
a transcript and the caller pauses the Job instead of fabricating a cue.
``UnsupportedMediaError`` covers every media file the adapter refuses to decode
(empty, no audio track, encrypted or corrupt) before transcription starts.
"""

from __future__ import annotations

__all__ = [
    "AsrError",
    "DependencyError",
    "EmptyMediaError",
    "MissingModelError",
    "NoAudioTrackError",
    "UnsupportedMediaError",
]


class AsrError(Exception):
    """Base class for classified ASR adapter failures."""


class MissingModelError(AsrError):
    """A required ASR model is absent from the runtime-granted asset directory."""

    def __init__(self, model_id: str) -> None:
        super().__init__(f"required ASR model is missing: {model_id}")
        self.model_id = model_id


class DependencyError(AsrError):
    """An inference runtime is not importable in this engine.

    Distinct from ``MissingModelError``: the weights are present but the Python
    package (``onnxruntime``, ``funasr``, ``torch`` or the whisper.cpp binary)
    that runs them is not installed, so the failure is a packaging defect, not a
    missing model.
    """

    def __init__(self, dependency: str) -> None:
        super().__init__(f"ASR inference dependency is not installed: {dependency}")
        self.dependency = dependency


class UnsupportedMediaError(AsrError):
    """The input media cannot be decoded or has no usable audio.

    Raised before transcription for an empty, corrupt, encrypted or
    audio-track-less file. The file extension is never treated as evidence that
    decoding succeeded.
    """


class EmptyMediaError(UnsupportedMediaError):
    """The input media file is empty."""


class NoAudioTrackError(UnsupportedMediaError):
    """The input container has no audio track."""
