"""Text recognition for OCR.

RapidOCR uses ``onnxruntime`` and reads weights from the verified asset set.
Missing weights raise ``MissingModelError`` so the caller can pause. A missing
inference runtime raises ``DependencyError`` instead.

The fixture recognizer reads the recognized text from the synthetic detector
fixture, so the pipeline is fully deterministic in tests without model weights.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol

from .detect import load_detector_fixture
from .errors import DependencyError, MissingModelError, OcrError
from .geometry import bbox_of
from .model_assets import RAPID_OCR, ModelAssets
from .types import DetectedRegion

__all__ = [
    "FixtureRecognizer",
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

    def recognize(self, image_path: Path, region: DetectedRegion) -> Recognition:
        """Recognize one detected region (crop from ``image_path``)."""


def _import(module: str):
    """Lazy import with a classified ``DependencyError`` instead of ImportError."""

    try:
        return __import__(module, fromlist=["*"])
    except ImportError as error:
        raise DependencyError(module) from error


def _crop_region(image_path: Path, region: DetectedRegion):
    """Crop the region's normalized bbox from the page as an RGB image."""

    pillow = _import("PIL.Image")
    x0, y0, x1, y1 = bbox_of(region.polygon)
    with pillow.open(image_path) as handle:
        width, height = handle.size
        rgb = handle.convert("RGB")
    box = (
        max(0, int(x0 * width)),
        max(0, int(y0 * height)),
        min(width, int(x1 * width) + 1),
        min(height, int(y1 * height) + 1),
    )
    return rgb.crop(box)


class RapidOcrRecognizer:
    """RapidOCR through ``onnxruntime``.

    The PP-OCRv5 recognition model is loaded lazily from the verified asset and
    run with a greedy CTC decode. The catalog supplies its vocabulary alongside
    the recognizer in ``rec/inference.yml``. The comic detector owns detection.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def recognize(self, image_path: Path, region: DetectedRegion) -> Recognition:
        self._assets.require_rapid_ocr()
        np = _import("numpy")
        ort = _import("onnxruntime")

        files_dir = self._assets.files_dir(self._assets.rapid_ocr)
        model_path = files_dir / "rec" / "inference.onnx"
        session = ort.InferenceSession(
            str(model_path), providers=["CPUExecutionProvider"]
        )
        crop = _crop_region(image_path, region)
        tensor = _rec_preprocess(np, crop)
        input_name = session.get_inputs()[0].name
        output = session.run(None, {input_name: tensor})[0]
        alphabet = _rec_alphabet(_rec_metadata(session), files_dir)
        text, confidence = _rec_decode(np, output, alphabet)
        return Recognition(text=text, confidence=confidence)


def _rec_metadata(session: Any) -> dict[str, str]:

    modelmeta = session.get_modelmeta()
    custom = getattr(modelmeta, "custom_metadata_map", None)
    if isinstance(custom, dict):
        return custom
    # Older onnxruntime builds expose the same data as metadata_props.
    props = getattr(modelmeta, "metadata_props", None) or ()
    return {entry.key: entry.value for entry in props}


def _rec_preprocess(np: Any, crop: Any) -> Any:

    target = max(1, min(1536, round(48 * crop.width / crop.height)))
    gray = crop.convert("L").resize((target, 48))
    tensor = np.zeros((1, 3, 48, max(320, target)), dtype=np.float32)
    tensor[0, :, :, :target] = np.asarray(gray, dtype=np.float32) / 127.5 - 1
    return tensor


def _rec_alphabet(meta: dict[str, str], files_dir: Path) -> list[str]:

    character = meta.get("character")
    if character:
        return character.splitlines()

    try:
        config = (files_dir / "rec" / "inference.yml").read_text(encoding="utf-8")
        lines = config.split("\n")
        postprocess = lines.index("PostProcess:")
        start = lines.index("  character_dict:", postprocess + 1) + 1
    except (OSError, ValueError) as error:
        raise MissingModelError(RAPID_OCR.model_id) from error

    alphabet = []
    for line in lines[start:]:
        if not line.startswith("  - "):
            break
        value = line[4:]
        if value.startswith("'") and value.endswith("'"):
            value = value[1:-1].replace("''", "'")
        if not value:
            raise MissingModelError(RAPID_OCR.model_id)
        alphabet.append(value)
    if not alphabet:
        raise MissingModelError(RAPID_OCR.model_id)
    return alphabet


def _rec_decode(np: Any, output: Any, alphabet: list[str]) -> tuple[str, float]:
    """Greedy CTC decode: argmax per step, collapse repeats, drop the blank."""

    del np
    indices = output[0].argmax(axis=-1)
    probs = output[0].max(axis=-1)
    # Blank is index 0 in the PP-OCR key alphabet convention.
    scores: list[float] = []
    decoded: list[str] = []
    previous = 0
    for index, probability in zip(indices.tolist(), probs.tolist()):
        if index != 0 and index != previous:
            if 0 < index <= len(alphabet):
                decoded.append(alphabet[index - 1])
                scores.append(probability)
            elif index == len(alphabet) + 1:
                decoded.append(" ")
        previous = index
    text = "".join(decoded).strip()
    confidence = float(sum(scores) / max(len(scores), 1))
    return text, confidence


class FixtureRecognizer:
    """Deterministic recognition from the synthetic detector fixture."""

    def __init__(self, fixture_path: Path) -> None:
        self._fixture_path = fixture_path

    def recognize(self, image_path: Path, region: DetectedRegion) -> Recognition:
        del image_path
        data = load_detector_fixture(self._fixture_path)
        page = data.get("page")
        width = page.get("width") if isinstance(page, dict) else None
        height = page.get("height") if isinstance(page, dict) else None
        for entry in data.get("regions", []):
            if not isinstance(entry, dict):
                continue
            polygon_px = entry.get("polygon")
            if not isinstance(polygon_px, list) or len(polygon_px) < 3:
                continue
            normalized = region.polygon
            # Match by the normalized polygon so the recognizer is robust to a
            # reordered region list (index-free, deterministic).
            from .geometry import normalize_polygon

            candidate = normalize_polygon(
                tuple((float(x), float(y)) for x, y in polygon_px),
                width=width,
                height=height,
            )
            if candidate == normalized:
                text = entry.get("text")
                return Recognition(
                    text=text if isinstance(text, str) else "",
                    confidence=float(entry.get("confidence", 1.0)),
                )
        raise OcrError("fixture recognizer found no matching region")


def build_recognizer(
    assets: ModelAssets,
    *,
    fixture_path: Path | None,
    source_lang: str | None,
) -> Recognizer:
    """Use the shipped ONNX recognizer for every language outside fixtures."""

    if fixture_path is not None:
        return FixtureRecognizer(fixture_path)
    return RapidOcrRecognizer(assets)
