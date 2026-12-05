"""Classified OCR failures.

``MissingModelError`` is the ``MODEL_UNAVAILABLE`` pause from
``docs/design/16-model-manager.md`` §1: when a required manga/detector weight is
not in the granted asset directory, the adapter refuses to invent a result and
the caller pauses the Job instead of running a placeholder recognition.
"""

from __future__ import annotations

__all__ = ["MissingModelError", "OcrError", "UnsupportedImageError"]


class OcrError(Exception):
    """Base class for classified OCR adapter failures."""


class MissingModelError(OcrError):
    """A required model is absent from the runtime-granted asset directory."""

    def __init__(self, model_id: str) -> None:
        super().__init__(f"required OCR model is missing: {model_id}")
        self.model_id = model_id


class UnsupportedImageError(OcrError):
    """The input image cannot be decoded as a page."""
