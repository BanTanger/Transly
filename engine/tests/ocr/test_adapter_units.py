"""Writing-mode classification, locator stability, model-asset verification."""

from __future__ import annotations

import hashlib
import io
import json
from pathlib import Path

import pytest
from PIL import Image

from transly_engine.ocr.detect import decode_page
from transly_engine.ocr.errors import (
    DependencyError,
    MissingModelError,
    UnsupportedImageError,
)
from transly_engine.ocr.locator import (
    EXTRACTOR_VERSION,
    durable_source_locator,
    origin_key,
)
from transly_engine.ocr.model_assets import (
    MANGA_OCR,
    ModelAssets,
    resolve_model_assets,
)
from transly_engine.ocr.writing import classify_writing_mode, default_writing_mode

# A fixed asset id, as the installer mints one at finish time.
_ASSET_ID = "019ba100-0000-7000-8000-000000000001"


def test_japanese_defaults_to_vertical_rl():
    assert default_writing_mode("ja") == "vertical_rl"
    assert default_writing_mode("en") == "horizontal_ltr"


def test_tall_narrow_cjk_region_is_vertical():
    mode = classify_writing_mode((0.1, 0.1, 0.2, 0.8), source_lang="ja")
    assert mode == "vertical_rl"


def test_wide_cjk_region_is_horizontal():
    mode = classify_writing_mode((0.1, 0.1, 0.8, 0.2), source_lang="ja")
    assert mode == "horizontal_ltr"


def test_locator_is_layout_based_not_text_hash():
    first = durable_source_locator(page_index=0, panel=0, bubble=0, line=0)
    second = durable_source_locator(page_index=0, panel=0, bubble=0, line=1)
    assert first != second
    assert first == "comic:page:0:panel:0:bubble:0:line:0"


def test_origin_key_embeds_extractor_version():
    key = origin_key(durable_source_locator(page_index=0, panel=0, bubble=0, line=0))
    assert key.startswith(f"{EXTRACTOR_VERSION}:")


def _write(path: Path, content: bytes) -> str:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return hashlib.sha256(content).hexdigest()


def _granted_assets(tmp_path: Path, *, hash_ok: bool = True) -> Path:
    """A fake installed layout matching ``design/16`` §1.

    ``<root>/installed/<asset_id>/manifest.json`` carries the catalog id, and the
    members live under ``<root>/installed/<asset_id>/files/<path>``.
    """

    root = tmp_path / "models"
    asset_dir = root / "installed" / _ASSET_ID
    files_dir = asset_dir / "files"
    manifest = {
        "id": MANGA_OCR.model_id,
        "files": [
            {"path": relative, "sha256": expected}
            for relative, expected in MANGA_OCR.files
        ],
    }
    _write(asset_dir / "manifest.json", json.dumps(manifest).encode())
    for relative, expected in MANGA_OCR.files:
        content = expected.encode() if hash_ok else b"wrong-bytes"
        _write(files_dir / relative, content)
    return root


@pytest.mark.parametrize("source_lang", ["ja", "zh", "zh-Hans", "zh-Hant", "ko", "en", None])
def test_packaged_recognition_uses_rapidocr(tmp_path, source_lang):
    from transly_engine.ocr.recognize import RapidOcrRecognizer, build_recognizer

    recognizer = build_recognizer(
        resolve_model_assets(tmp_path), fixture_path=None, source_lang=source_lang
    )
    assert isinstance(recognizer, RapidOcrRecognizer)


def test_missing_manga_model_raises_pause(tmp_path):
    assets = resolve_model_assets(tmp_path / "empty")
    with pytest.raises(MissingModelError, match="manga-ocr-base"):
        assets.require_manga()


def test_wrong_hash_is_a_missing_model(tmp_path):
    root = _granted_assets(tmp_path, hash_ok=False)
    assets = resolve_model_assets(root)
    with pytest.raises(MissingModelError):
        assets.require_manga()


def test_installed_layout_resolves_files_dir(tmp_path):
    root = _granted_assets(tmp_path)
    assets = resolve_model_assets(root)
    # The installed members directory must resolve under `installed/<asset_id>/files`.
    files_dir = assets.files_dir(MANGA_OCR)
    assert files_dir.is_dir()
    assert (files_dir / "model.safetensors").is_file()


def test_a_receipt_without_a_manifest_id_is_not_matched(tmp_path):
    root = tmp_path / "models"
    asset_dir = root / "installed" / _ASSET_ID
    asset_dir.mkdir(parents=True)
    (asset_dir / "manifest.json").write_text(
        json.dumps({"id": "some-other-model"}), encoding="utf-8"
    )
    assets = resolve_model_assets(root)
    with pytest.raises(MissingModelError, match="manga-ocr-base"):
        assets.require_manga()


def test_model_assets_resolves_relative_to_absolute(tmp_path):
    assets = resolve_model_assets(Path("."))
    assert assets.root.is_absolute()


def test_missing_inference_dependency_is_not_a_missing_model():
    from transly_engine.ocr.detect import _import

    with pytest.raises(DependencyError, match="transly_engine_never_installed_xyz"):
        _import("transly_engine_never_installed_xyz")


def test_detector_postprocess_assigns_unique_layout_addresses():
    # Two separated text components on one real page must land in distinct
    # (panel, bubble, line) addresses, never the old all-zero collision.
    from transly_engine.ocr.detect import _assign_layout

    layout = _assign_layout(
        [
            (100.0, 100.0, 200.0, 300.0),   # left component
            (320.0, 100.0, 420.0, 300.0),   # right component, same row
        ]
    )
    assert len(layout) == 2
    assert len(set(layout)) == 2  # unique addresses


def test_detector_postprocess_stacked_components_get_distinct_lines():
    from transly_engine.ocr.detect import _assign_layout

    # Two components in the same panel and bubble (overlapping y-band) must
    # differ by line ordinal, so their durable locators never collide.
    layout = _assign_layout(
        [
            (100.0, 100.0, 300.0, 260.0),   # top line
            (100.0, 140.0, 300.0, 300.0),   # bottom line, same bubble
        ]
    )
    assert len(set(layout)) == 2
    assert layout[0][:2] == layout[1][:2]  # same panel and bubble
    assert layout[0][2] != layout[1][2]    # different line ordinal


def test_model_assets_require_uses_the_instance_field(tmp_path):
    # A custom requirement on the instance must be verified, not the module
    # constant; otherwise a swapped requirement silently verifies the wrong id.
    from transly_engine.ocr.model_assets import ModelRequirement

    content = b"fake-detector-bytes"
    digest = hashlib.sha256(content).hexdigest()
    requirement = ModelRequirement("fake-det", (("fake-det.onnx", digest),))
    root = tmp_path / "models"
    files_dir = root / "installed" / "asset-1" / "files"
    files_dir.mkdir(parents=True)
    (root / "installed" / "asset-1" / "manifest.json").write_text(
        json.dumps({"id": "fake-det"}), encoding="utf-8"
    )
    (files_dir / "fake-det.onnx").write_bytes(content)

    assets = ModelAssets(root=root, detector=requirement)
    assert assets.require_detector() is None  # resolves the custom id, not the constant
    assert assets.files_dir(requirement) == files_dir


def test_rec_alphabet_prefers_embedded_metadata(tmp_path):
    from transly_engine.ocr.recognize import _rec_alphabet

    assert _rec_alphabet({"character": "a\nb\nc"}, tmp_path) == ["a", "b", "c"]


def test_rec_alphabet_preserves_catalog_indices_and_ctc_space(tmp_path):
    import numpy as np
    from transly_engine.ocr.recognize import _rec_alphabet, _rec_decode

    (tmp_path / "rec").mkdir()
    (tmp_path / "rec" / "inference.yml").write_text(
        "PreProcess:\n  transform_ops:\n  - DecodeImage:\n"
        "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n"
        "  - \u3000\n  - 一\n  - '0'\n  - ''''\n  - \\\n"
        "  - A\n  - '#'\n",
        encoding="utf-8",
    )
    alphabet = _rec_alphabet({}, tmp_path)
    assert alphabet == ["\u3000", "一", "0", "'", "\\", "A", "#"]
    output = np.eye(9)[[6, 6, 0, 3, 8, 2, 4, 7]][None]
    assert _rec_decode(np, output, alphabet) == ("A0 一'#", 1.0)


def test_rec_alphabet_missing_both_sources_is_a_missing_model(tmp_path):
    from transly_engine.ocr.recognize import _rec_alphabet

    with pytest.raises(MissingModelError, match="rapidocr-ppocrv5-onnx"):
        _rec_alphabet({}, tmp_path)


def test_rapid_ocr_catalog_layout_does_not_require_a_key_file(tmp_path):
    # A catalog-shaped install (rec/inference.onnx, no ppocr_keys_v1.txt) must
    # clear the requirement and fail only on the missing onnxruntime runtime,
    # never on a key file the installer does not write.
    from transly_engine.ocr.model_assets import ModelRequirement
    from transly_engine.ocr.recognize import RapidOcrRecognizer
    from transly_engine.ocr.types import DetectedRegion

    content = b"onnx-bytes"
    digest = hashlib.sha256(content).hexdigest()
    requirement = ModelRequirement(
        "rapidocr-ppocrv5-onnx", (("rec/inference.onnx", digest),)
    )
    root = tmp_path / "models"
    files_dir = root / "installed" / "asset-1" / "files" / "rec"
    files_dir.mkdir(parents=True)
    (root / "installed" / "asset-1" / "manifest.json").write_text(
        json.dumps({"id": "rapidocr-ppocrv5-onnx"}), encoding="utf-8"
    )
    (files_dir / "inference.onnx").write_bytes(content)

    recognizer = RapidOcrRecognizer(
        ModelAssets(root=root, rapid_ocr=requirement)
    )
    region = DetectedRegion(
        polygon=((0.1, 0.1), (0.2, 0.1), (0.2, 0.2), (0.1, 0.2)),
        confidence=1.0,
    )
    with pytest.raises(DependencyError):
        recognizer.recognize(Path("page.png"), region)


def test_a_page_decodes_in_every_format_pillow_supports(tmp_path):
    """A page is any image Pillow decodes; the PNG-only probe rejected AVIF (#120)."""

    for suffix, image_format in (
        ("png", "PNG"),
        ("jpg", "JPEG"),
        ("webp", "WEBP"),
        ("gif", "GIF"),
        ("bmp", "BMP"),
        ("tiff", "TIFF"),
        ("avif", "AVIF"),
    ):
        page = tmp_path / f"page.{suffix}"
        Image.new("RGB", (1280, 1817), (248, 248, 248)).save(page, format=image_format)
        width, height, rgb = decode_page(page)
        assert (width, height) == (1280, 1817), suffix
        assert rgb.size == (1280, 1817), suffix


def test_a_page_whose_pixels_cannot_be_decoded_is_classified(tmp_path):
    """A readable header is not a page: the pixels must decode too.

    Pillow reports a decode failure after a successful open (a truncated file
    raises ``OSError``, an AVIF frame it refuses raises ``RuntimeError``), so the
    read is classified as a unit instead of leaking a crash from ``detect``.
    """

    buf = io.BytesIO()
    Image.new("RGB", (64, 48), (9, 9, 9)).save(buf, format="PNG")
    page = tmp_path / "page.png"
    page.write_bytes(buf.getvalue()[:48])
    with pytest.raises(UnsupportedImageError):
        decode_page(page)


def test_bytes_that_are_not_an_image_are_classified(tmp_path):
    page = tmp_path / "page.png"
    page.write_bytes(b"\x89PNG\r\n\x1a\n" + b"\x00" * 48)
    with pytest.raises(UnsupportedImageError):
        decode_page(page)
