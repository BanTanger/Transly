"""Writing-mode classification, locator stability, model-asset verification."""

from __future__ import annotations

import hashlib
from pathlib import Path

import pytest

from transly_engine.ocr.errors import MissingModelError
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
    root = tmp_path / "models"
    for relative, expected in MANGA_OCR.files:
        target = root / MANGA_OCR.model_id / relative
        content = (
            expected.encode() if hash_ok else b"wrong-bytes"
        )
        _write(target, content)
    return root


def test_missing_manga_model_raises_pause(tmp_path):
    assets = resolve_model_assets(tmp_path / "empty")
    with pytest.raises(MissingModelError, match="manga-ocr-base"):
        assets.require_manga()


def test_wrong_hash_is_a_missing_model(tmp_path):
    root = _granted_assets(tmp_path, hash_ok=False)
    assets = resolve_model_assets(root)
    with pytest.raises(MissingModelError):
        assets.require_manga()


def test_has_manga_detects_presence_without_hash_requirement(tmp_path):
    root = _granted_assets(tmp_path, hash_ok=False)
    assets = resolve_model_assets(root)
    assert assets.has_manga


def test_model_assets_resolves_relative_to_absolute(tmp_path):
    assets = resolve_model_assets(Path("."))
    assert assets.root.is_absolute()
