"""Classified image-repair failures.

``MissingModelError`` is the ``MODEL_UNAVAILABLE`` pause: when the LaMa weights
are not in the granted asset directory, the adapter refuses to invent a clean
plate and the caller pauses instead of running a placeholder inpainting.
``DependencyError`` is distinct: the weights are present but the inference
runtime (``onnxruntime``) is not importable. Both are classified, never a silent
color-fill fallback.
"""

from __future__ import annotations

__all__ = [
    "DependencyError",
    "FontError",
    "ImageError",
    "MissingModelError",
    "UnsupportedImageError",
]


class ImageError(Exception):
    """Base class for classified image-capability failures."""


class MissingModelError(ImageError):
    """A required model is absent from the runtime-granted asset directory."""

    def __init__(self, model_id: str) -> None:
        super().__init__(f"required inpainting model is missing: {model_id}")
        self.model_id = model_id


class DependencyError(ImageError):
    """An inference runtime is not importable in this engine."""

    def __init__(self, dependency: str) -> None:
        super().__init__(f"image inference dependency is not installed: {dependency}")
        self.dependency = dependency


class UnsupportedImageError(ImageError):
    """The input image cannot be decoded as a page."""


class FontError(ImageError):
    """No font with the required CJK coverage is available for typesetting."""

    def __init__(self, detail: str) -> None:
        super().__init__(f"typeset font unavailable: {detail}")
        self.detail = detail
