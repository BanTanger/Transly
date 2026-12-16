"""Classified OCR failures.

``MissingModelError`` is the ``MODEL_UNAVAILABLE`` pause from
``docs/design/16-model-manager.md`` §1: when a required manga/detector weight is
not in the granted asset directory, the adapter refuses to invent a result and
the caller pauses the Job instead of running a placeholder recognition.
"""

from __future__ import annotations

__all__ = [
    "DependencyError",
    "DetectorInferenceError",
    "DuplicateLocatorError",
    "InvalidGeometryError",
    "MissingModelError",
    "OcrError",
    "UnsupportedImageError",
]


class OcrError(Exception):
    """Base class for classified OCR adapter failures."""


class MissingModelError(OcrError):
    """A required model is absent from the runtime-granted asset directory."""

    def __init__(self, model_id: str) -> None:
        super().__init__(f"required OCR model is missing: {model_id}")
        self.model_id = model_id


class DependencyError(OcrError):
    """An inference runtime is not importable in this engine.

    Distinct from ``MissingModelError``: the weights are present but the Python
    package (``onnxruntime``, ``transformers``, ``torch``, ``numpy``, ``pillow``)
    that runs them is not installed, so the failure is a packaging defect, not a
    missing model.
    """

    def __init__(self, dependency: str) -> None:
        super().__init__(f"OCR inference dependency is not installed: {dependency}")
        self.dependency = dependency


class DetectorInferenceError(OcrError):
    """The installed detector could not run or returned an invalid mask."""


class InvalidGeometryError(OcrError):
    """A detector emitted a region that is not a valid normalized polygon.

    The model's mask is untrusted input, so the adapter validates every region it
    derives from it. A violation is a classified failure (the stage cannot
    produce a unit result) and never a silently dropped or clamped region.
    """


class DuplicateLocatorError(OcrError):
    """Two OCR blocks resolved to the same durable locator on one page."""

    def __init__(self, locator: str) -> None:
        super().__init__(f"duplicate OCR locator: {locator}")
        self.locator = locator


class UnsupportedImageError(OcrError):
    """The input image cannot be decoded as a page."""
