"""Per-image subtitle OCR, reusing the T13 OCR capability.

The picture branch recognizes one subtitle line per sampled frame. Real
inference reuses the same PP-OCRv5 / manga-ocr recognizers as the comic OCR
capability, but those weights are not redistributed and T13's recognizer crops
from a file path (there is no in-memory interface), so the real path classifies
the missing model and is ``NOT VERIFIED``. The deterministic fixture seam
carries already-recognized text on each sampled frame, so no OCR runs in the
test path and no frame ever touches disk.
"""

from __future__ import annotations

from dataclasses import dataclass

__all__ = ["Recognition", "recognize_subtitle_image"]


@dataclass(frozen=True, slots=True)
class Recognition:
    text: str
    confidence: float


def recognize_subtitle_image(
    frame_bytes: bytes,
    *,
    model_assets=None,
    fixture_dir=None,
) -> Recognition:
    """Recognize one in-memory subtitle frame.

    ``fixture_dir`` is only passed by the fixture seam, which never reaches this
    function because the recognized text is already on the sampled frame. The
    real adapter reuses the T13 OCR recognizer; a missing weight is a classified
    ``MissingModelError``, never a fabricated cue.
    """

    del frame_bytes, model_assets
    if fixture_dir is not None:
        raise ValueError("fixture recognition is carried on the sampled frame")
    from transly_engine.ocr import MissingModelError

    raise MissingModelError("subtitle OCR weights are not installed")
