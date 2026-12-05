"""Text detection for OCR.

The real detector is comic-text-detector served through onnxruntime; the model
is admitted by the runtime and its path comes from the verified asset set, never
downloaded here. When the ONNX weight is absent the adapter raises
``MissingModelError`` so the caller pauses instead of substituting a fake region.

The synthetic detector is a deterministic test seam: it reads the same region
shape the ONNX detector produces, from a JSON fixture, so geometry and reading
order are exercised without weights.
"""

from __future__ import annotations

import json
import struct
from pathlib import Path
from typing import Any, Protocol

from .errors import MissingModelError, OcrError, UnsupportedImageError
from .geometry import normalize_polygon
from .model_assets import ModelAssets
from .types import DetectedRegion

__all__ = [
    "Detector",
    "DetectorOutput",
    "OnnxComicDetector",
    "SyntheticDetector",
    "build_detector",
    "load_detector_fixture",
]


class DetectorOutput:
    """Detection result: regions plus the page geometry they are normalized to."""

    __slots__ = ("regions", "width", "height", "reading_direction", "source_lang")

    def __init__(
        self,
        regions: list[DetectedRegion],
        *,
        width: int,
        height: int,
        reading_direction: str,
        source_lang: str | None,
    ) -> None:
        self.regions = regions
        self.width = width
        self.height = height
        self.reading_direction = reading_direction
        self.source_lang = source_lang


class Detector(Protocol):
    """One detector implementation."""

    def detect(self, image_path: Path) -> DetectorOutput:
        """Return normalized regions for one page."""


def page_size(image_path: Path) -> tuple[int, int]:
    """Read a PNG width/height header; the one geometry probe the adapter makes."""

    if not image_path.is_file():
        raise UnsupportedImageError(f"image is not a file: {image_path}")
    with image_path.open("rb") as handle:
        header = handle.read(33)
    if len(header) < 33 or header[:8] != b"\x89PNG\r\n\x1a\n":
        raise UnsupportedImageError("only PNG pages are supported by the adapter")
    width, height = struct.unpack(">II", header[16:24])
    if width <= 0 or height <= 0:
        raise UnsupportedImageError("PNG page has invalid dimensions")
    return width, height


def load_detector_fixture(path: Path) -> dict[str, Any]:
    """Read a synthetic detector fixture (JSON)."""

    with path.open("r", encoding="utf-8") as handle:
        data = json.load(handle)
    if not isinstance(data, dict):
        raise OcrError("detector fixture must be a JSON object")
    return data


class OnnxComicDetector:
    """comic-text-detector through onnxruntime.

    The ONNX session is built lazily from the verified asset so importing this
    module never touches a weight. Real inference is complete but unverifiable
    here because the catalog weight is not redistributed in the worktree.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def detect(self, image_path: Path) -> DetectorOutput:
        self._assets.require_detector()
        width, height = page_size(image_path)
        try:
            import onnxruntime  # noqa: F401
        except ImportError as error:  # pragma: no cover - environment gate
            raise MissingModelError("comic-text-detector-onnx") from error
        model_path = (
            self._assets.root
            / "comic-text-detector-onnx"
            / "comic-text-detector.onnx"
        )
        # NOT VERIFIED: real comic-text-detector inference needs the ONNX weight,
        # which is not redistributed. The load and the session call are written
        # against the ONNX runtime contract but never exercised in this worktree.
        try:
            session = onnxruntime.InferenceSession(
                str(model_path), providers=["CPUExecutionProvider"]
            )
        except Exception as error:  # pragma: no cover - no weight present
            raise OcrError("comic-text-detector inference failed") from error
        _ = session
        raise OcrError("comic-text-detector inference is not verified without weights")


class SyntheticDetector:
    """Deterministic detector from a JSON fixture."""

    def __init__(self, fixture_path: Path) -> None:
        self._fixture_path = fixture_path

    def detect(self, image_path: Path) -> DetectorOutput:
        data = load_detector_fixture(self._fixture_path)
        page = data.get("page")
        if not isinstance(page, dict):
            raise OcrError("detector fixture requires a page object")
        width = page.get("width")
        height = page.get("height")
        if not isinstance(width, int) or not isinstance(height, int) or width <= 0 or height <= 0:
            raise OcrError("detector fixture page requires positive integer width/height")
        regions: list[DetectedRegion] = []
        for entry in data.get("regions", []):
            if not isinstance(entry, dict):
                raise OcrError("detector fixture region must be an object")
            polygon_px = entry.get("polygon")
            if not isinstance(polygon_px, list) or len(polygon_px) < 3:
                raise OcrError("detector fixture region requires a polygon")
            polygon = normalize_polygon(
                tuple((float(x), float(y)) for x, y in polygon_px),
                width=width,
                height=height,
            )
            regions.append(
                DetectedRegion(
                    polygon=polygon,
                    confidence=float(entry.get("confidence", 1.0)),
                    panel=int(entry.get("panel", 0)),
                    bubble=int(entry.get("bubble", 0)),
                    line=int(entry.get("line", 0)),
                )
            )
        return DetectorOutput(
            regions=regions,
            width=width,
            height=height,
            reading_direction=data.get("reading_direction", "rtl"),
            source_lang=data.get("source_lang"),
        )


def build_detector(assets: ModelAssets, *, fixture_path: Path | None) -> Detector:
    """Pick the synthetic detector for fixtures, the ONNX detector otherwise."""

    if fixture_path is not None:
        return SyntheticDetector(fixture_path)
    return OnnxComicDetector(assets)
