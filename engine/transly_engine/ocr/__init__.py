"""OCR capability: verified detection, recognition, geometry and manga order.

The package resolves model assets granted by the runtime (never downloads),
normalizes geometry to the upright page and produces a reproducible right-to-left
comic reading order. Real manga-ocr/RapidOCR/comic-text-detector weights are not
redistributed, so the real-recognition paths are complete but unverifiable in
this worktree; the synthetic detector/recognizer seams exercise the full
geometry and ordering pipeline deterministically.
"""

from __future__ import annotations

from .detect import DetectorOutput
from .errors import (
    DependencyError,
    DetectorInferenceError,
    DuplicateLocatorError,
    InvalidGeometryError,
    MissingModelError,
    OcrError,
    UnsupportedImageError,
)
from .geometry import GeometryError
from .model_assets import ModelAssets, resolve_model_assets
from .ordering import order_comic_blocks
from .pipeline import OcrRun, run_detect_text, run_ocr
from .types import (
    DetectedRegion,
    OcrBlock,
    OcrPageResult,
    OcrWarning,
)
from .warnings import LOW_CONFIDENCE_THRESHOLD

__all__ = [
    "DependencyError",
    "DetectedRegion",
    "DetectorInferenceError",
    "DetectorOutput",
    "DuplicateLocatorError",
    "GeometryError",
    "InvalidGeometryError",
    "LOW_CONFIDENCE_THRESHOLD",
    "MissingModelError",
    "ModelAssets",
    "OcrBlock",
    "OcrError",
    "OcrPageResult",
    "OcrRun",
    "OcrWarning",
    "UnsupportedImageError",
    "order_comic_blocks",
    "resolve_model_assets",
    "run_detect_text",
    "run_ocr",
]
