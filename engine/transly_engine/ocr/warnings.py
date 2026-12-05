"""Non-fatal OCR observations.

Low confidence and empty recognition never become a fake success: the caller
keeps the original image and attaches a warning. The codes are the frozen
``WarningCode`` members ``OCR_LOW_CONFIDENCE`` and ``ASSET_MISSING``.
"""

from __future__ import annotations

from .types import ASSET_MISSING, OCR_LOW_CONFIDENCE, OcrWarning

__all__ = [
    "LOW_CONFIDENCE_THRESHOLD",
    "asset_missing",
    "empty_result",
    "low_confidence",
]

LOW_CONFIDENCE_THRESHOLD = 0.6


def low_confidence(block_count: int) -> OcrWarning:
    """Warning when recognition confidence is below the usable threshold."""

    return OcrWarning(
        code=OCR_LOW_CONFIDENCE,
        message=f"{block_count} block(s) recognized below the confidence threshold",
    )


def empty_result() -> OcrWarning:
    """Warning when recognition produced no usable text."""

    return OcrWarning(
        code=OCR_LOW_CONFIDENCE,
        message="recognition produced no usable text; keeping the original image",
    )


def asset_missing(model_id: str) -> OcrWarning:
    """Warning for a downgraded missing-model pause that kept the original."""

    return OcrWarning(
        code=ASSET_MISSING,
        message=f"required model {model_id!r} is absent; keeping the original image",
    )
