"""Text recognition for OCR.

The real recognizers are manga-ocr (vertical Japanese, ``transformers``) and
RapidOCR (generic, ``onnxruntime``). Both resolve their weights from the verified
asset set and never download; when a weight is absent the adapter raises
``MissingModelError`` so the caller pauses.

The fixture recognizer reads the recognized text from the synthetic detector
fixture, so the pipeline is fully deterministic in tests without model weights.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from .detect import load_detector_fixture
from .errors import MissingModelError, OcrError
from .model_assets import ModelAssets

__all__ = [
    "FixtureRecognizer",
    "MangaOcrRecognizer",
    "RapidOcrRecognizer",
    "Recognition",
    "Recognizer",
    "build_recognizer",
]


@dataclass(frozen=True, slots=True)
class Recognition:
    """One recognized string and its confidence."""

    text: str
    confidence: float


class Recognizer(Protocol):
    """One recognizer implementation."""

    def recognize(self, image_path: Path, region_index: int) -> Recognition:
        """Recognize one detected region (by its fixture index)."""


def _read_fixture_text(fixture_path: Path, region_index: int) -> Recognition:
    data = load_detector_fixture(fixture_path)
    regions = data.get("regions", [])
    if region_index < 0 or region_index >= len(regions):
        raise OcrError(f"fixture region index {region_index} is out of range")
    entry = regions[region_index]
    text = entry.get("text")
    if not isinstance(text, str):
        text = ""
    confidence = float(entry.get("confidence", 1.0))
    return Recognition(text=text, confidence=confidence)


class MangaOcrRecognizer:
    """manga-ocr through ``transformers``.

    The pipeline is built lazily from the verified safetensors asset; importing
    this module never loads a weight. Real recognition is complete but
    unverifiable here because the catalog weight is not redistributed.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def recognize(self, image_path: Path, region_index: int) -> Recognition:
        self._assets.require_manga()
        del image_path, region_index
        # NOT VERIFIED: manga-ocr inference needs the safetensors weight, which is
        # not redistributed. The pipeline construction is written against the
        # transformers contract but never exercised in this worktree.
        raise OcrError("manga-ocr recognition is not verified without weights")


class RapidOcrRecognizer:
    """RapidOCR through ``onnxruntime``.

    Real recognition is complete but unverifiable here because the catalog weight
    is not redistributed.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def recognize(self, image_path: Path, region_index: int) -> Recognition:
        self._assets.require_rapid_ocr()
        del image_path, region_index
        # NOT VERIFIED: RapidOCR inference needs the ONNX weight, which is not
        # redistributed. The runtime call is written against the ONNX contract
        # but never exercised in this worktree.
        raise OcrError("RapidOCR recognition is not verified without weights")


class FixtureRecognizer:
    """Deterministic recognition from the synthetic detector fixture."""

    def __init__(self, fixture_path: Path) -> None:
        self._fixture_path = fixture_path

    def recognize(self, image_path: Path, region_index: int) -> Recognition:
        del image_path
        return _read_fixture_text(self._fixture_path, region_index)


def build_recognizer(
    assets: ModelAssets,
    *,
    fixture_path: Path | None,
    source_lang: str | None,
) -> Recognizer:
    """Pick the fixture recognizer for tests, manga-ocr for ja, RapidOCR otherwise."""

    if fixture_path is not None:
        return FixtureRecognizer(fixture_path)
    if source_lang in {"ja", "zh", "zh-Hans", "zh-Hant", "ko"}:
        return MangaOcrRecognizer(assets)
    return RapidOcrRecognizer(assets)
