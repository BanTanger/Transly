"""Text recognition for OCR.

The real recognizers are manga-ocr (vertical Japanese, ``transformers``) and
RapidOCR (generic, ``onnxruntime``). Both resolve their weights from the verified
asset set and never download; when a weight is absent the adapter raises
``MissingModelError`` so the caller pauses, and a missing Python inference
runtime raises ``DependencyError`` (a packaging defect), never ``MissingModelError``.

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
from .model_assets import ModelAssets
from .types import DetectedRegion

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


class MangaOcrRecognizer:
    """manga-ocr through ``transformers``.

    The vision-encoder/decoder model and tokenizer are loaded lazily from the
    verified ``manga-ocr-base`` asset; importing this module never loads a
    weight. Generation runs the real model. The exact tokenizer and generation
    contract are written against ``manga-ocr-base`` and are unverifiable here
    because the catalog weight is not redistributed.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def recognize(self, image_path: Path, region: DetectedRegion) -> Recognition:
        self._assets.require_manga()
        transformers = _import("transformers")
        torch = _import("torch")

        files_dir = self._assets.files_dir(self._assets.manga_ocr)
        model = transformers.VisionEncoderDecoderModel.from_pretrained(
            str(files_dir)
        )
        tokenizer = transformers.AutoTokenizer.from_pretrained(str(files_dir))
        crop = _crop_region(image_path, region)
        # Model input is one RGB crop as NCHW float32 in [0, 1].
        pixels = torch.from_numpy(_pil_to_array(crop)).float() / 255.0
        pixels = pixels.permute(2, 0, 1).unsqueeze(0)
        generated = model.generate(
            pixel_values=pixels,
            max_new_tokens=64,
            do_sample=False,
        )
        text = tokenizer.batch_decode(generated, skip_special_tokens=True)[0]
        return Recognition(text=text.strip(), confidence=1.0)


class RapidOcrRecognizer:
    """RapidOCR through ``onnxruntime``.

    The PP-OCRv5 recognition model is loaded lazily from the verified asset and
    run with a greedy CTC decode against the model's key alphabet. Detection is
    owned by the comic detector, so only ``rec/inference.onnx`` is used here.
    The exact preprocessing and alphabet are model-specific and unverifiable
    because the catalog weight is not redistributed.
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
        alphabet = _rec_alphabet(np, files_dir)
        text, confidence = _rec_decode(np, output, alphabet)
        return Recognition(text=text, confidence=confidence)


def _pil_to_array(rgb: Any) -> Any:
    np = _import("numpy")
    return np.asarray(rgb, dtype=np.float32)


def _rec_preprocess(np: Any, crop: Any) -> Any:
    """PP-OCRv5 rec input: grayscale, resize to 48px height, pad to a width."""

    array = np.asarray(crop.convert("L"), dtype=np.float32)
    height, width = array.shape[:2]
    target_height = 48
    scale = target_height / float(height)
    target_width = max(int(round(width * scale)), 1)
    resized = np.asarray(
        crop.convert("L").resize((target_width, target_height)), dtype=np.float32
    )
    normalized = (resized / 255.0 - 0.5) / 0.5
    return normalized[None, None, :, :]


def _rec_alphabet(np: Any, files_dir: Path) -> list[str]:
    """The recognition alphabet, from the model's key file or a built-in set."""

    del np
    key_path = files_dir / "rec" / "ppocr_keys_v1.txt"
    if key_path.is_file():
        try:
            return key_path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError):
            pass
    # A real install ships the full alphabet; the adapter refuses to guess a
    # production mapping, so recognition fails classified when it is absent.
    raise MissingModelError("rapidocr-ppocrv5-onnx")


def _rec_decode(np: Any, output: Any, alphabet: list[str]) -> tuple[str, float]:
    """Greedy CTC decode: argmax per step, collapse repeats, drop the blank."""

    del np
    indices = output[0].argmax(axis=-1)
    probs = output[0].max(axis=-1)
    # Blank is index 0 in the PP-OCR key alphabet convention.
    decoded: list[str] = []
    previous = 0
    for index, probability in zip(indices.tolist(), probs.tolist()):
        if index != 0 and index != previous:
            if 0 < index < len(alphabet):
                decoded.append(alphabet[index - 1])
        previous = index
    text = "".join(decoded).strip()
    confidence = float(sum(probs.tolist()) / max(len(probs.tolist()), 1))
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
    """Pick the fixture recognizer for tests, manga-ocr for ja, RapidOCR otherwise."""

    if fixture_path is not None:
        return FixtureRecognizer(fixture_path)
    if source_lang in {"ja", "zh", "zh-Hans", "zh-Hant", "ko"}:
        return MangaOcrRecognizer(assets)
    return RapidOcrRecognizer(assets)
