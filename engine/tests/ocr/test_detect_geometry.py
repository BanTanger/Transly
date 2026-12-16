
from __future__ import annotations

import os
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

import numpy as np
import pytest
from PIL import Image

from transly_engine.ocr import run_detect_text
from transly_engine.ocr.detect import COMIC_INPUT_SIZE, _normalize_component
from transly_engine.ocr.errors import (
    DetectorInferenceError,
    InvalidGeometryError,
    MissingModelError,
    OcrError,
)
from transly_engine.ocr.geometry import bbox_of
from transly_engine.ocr.model_assets import ModelAssets
from transly_engine.pipelines.registrations import ocr as registration
from transly_engine.protocol.errors import CapabilityFailure


@pytest.fixture
def session(monkeypatch, tmp_path):
    monkeypatch.setattr(ModelAssets, "require_detector", lambda self: None)
    monkeypatch.setattr(ModelAssets, "files_dir", lambda self, requirement: tmp_path)
    runtime = Mock()
    monkeypatch.setitem(sys.modules, "onnxruntime", runtime)
    session = runtime.InferenceSession.return_value
    session.get_inputs.return_value = [SimpleNamespace(name="images", shape=[1, 3, 1024, 1024])]
    return session


@pytest.mark.parametrize(
    "size, fitted",
    [
        ((1280, 1817), (721, 1024)),
        ((1817, 1280), (1024, 721)),
        ((600, 800), (768, 1024)),
        ((1125, 1635), (705, 1024)),
        ((512, 512), (1024, 1024)),
    ],
)
def test_detector_returns_page_fractions_for_ink_near_lower_right(tmp_path, session, size, fitted):
    page = tmp_path / "page.png"
    Image.new("RGB", size, (255, 128, 0)).save(page)
    width, height = fitted
    left, top = (1024 - width) // 2, (1024 - height) // 2
    seg = np.zeros((1, 1, 1024, 1024), dtype=np.float32)
    seg[0, 0, top + round(0.82 * height):top + height, left + round(0.82 * width):left + width] = 1
    outputs = {
        "blk": np.zeros((1, 64512, 7), dtype=np.float32),
        "seg": seg,
        "det": np.zeros((1, 2, 1024, 1024), dtype=np.float32),
    }

    def infer(names, inputs):
        assert set(inputs) == {"images"}
        tensor = inputs["images"]
        assert tensor.shape == (1, 3, 1024, 1024)
        assert tensor.dtype == np.float32
        assert tensor[0, :, top, left] == pytest.approx((1, 128 / 255, 0))
        assert np.count_nonzero(tensor[0, 0]) == width * height
        assert names == ["seg"]
        return [outputs[name] for name in names]

    session.run.side_effect = infer
    output = run_detect_text(page, model_assets=ModelAssets(tmp_path))
    assert (output.width, output.height) == size
    assert len(output.regions) == 1
    assert bbox_of(output.regions[0].polygon) == pytest.approx((0.82, 0.82, 1, 1), abs=1e-3)


def test_padding_cannot_create_or_connect_regions(tmp_path, session):
    page = tmp_path / "wide.png"
    Image.new("RGB", (1024, 512)).save(page)
    seg = np.zeros((1, 1, 1024, 1024), dtype=np.float32)
    seg[0, 0, 100:110, 100:110] = 1
    seg[0, 0, 255, 0:1024] = 1
    seg[0, 0, 256:320, :128] = 1
    seg[0, 0, 256:320, 896:] = 1
    session.run.return_value = [seg]
    output = run_detect_text(page, model_assets=ModelAssets(tmp_path))
    assert sorted(bbox_of(region.polygon) for region in output.regions) == [
        (0, 0, 0.125, 0.125), (0.875, 0, 1, 0.125)
    ]


class InvalidArgument(Exception):
    """ORT's pybind InvalidArgument is not a Python RuntimeError."""


@pytest.mark.parametrize("handler", [registration.detect_text, registration.ocr])
@pytest.mark.parametrize("failure", [InvalidArgument(), RuntimeError(), MemoryError(), None])
def test_detector_failures_are_not_retryable_transport_errors(tmp_path, session, handler, failure):
    page = tmp_path / "page.png"
    Image.new("RGB", (64, 32)).save(page)
    session.run.side_effect = failure
    session.run.return_value = [np.zeros((1, 64512, 7), dtype=np.float32)]
    with pytest.raises(CapabilityFailure) as raised:
        handler(SimpleNamespace(payload={"image_path": str(page)}))
    assert raised.value.domain_code == "IMG_INFERENCE_FAILED"
    assert raised.value.retryable is False


@pytest.mark.parametrize("shape", [(1, 1, 512, 1024), (1, 2, 1024, 1024), (1, 1, 1024, 1024)])
def test_bad_mask_is_not_an_empty_detection(tmp_path, session, shape):
    page = tmp_path / "page.png"
    Image.new("RGB", (32, 32)).save(page)
    mask = np.zeros(shape, dtype=np.float32)
    if shape == (1, 1, 1024, 1024):
        mask[0, 0, 100, 100] = np.nan
    session.run.return_value = [mask]
    with pytest.raises(DetectorInferenceError):
        run_detect_text(page, model_assets=ModelAssets(tmp_path))


def test_installed_comic_detector_on_portrait_page(tmp_path):
    root = os.environ.get("TRANSLY_MODEL_ASSETS")
    if not root:
        pytest.skip("set TRANSLY_MODEL_ASSETS to a models root with comic-text-detector-onnx")
    assets = ModelAssets(Path(root))
    try:
        assets.files_dir(assets.detector)
    except MissingModelError:
        pytest.skip("comic-text-detector-onnx is not installed under TRANSLY_MODEL_ASSETS")
    pytest.importorskip("onnxruntime")
    source = Path(__file__).resolve().parents[3] / "tests/fixtures/visual/manga-page-01.png"
    page = tmp_path / "portrait.avif"
    with Image.open(source) as image:
        image.convert("RGB").resize((1280, 1817)).save(page)
    output = run_detect_text(page, model_assets=assets)
    assert (output.width, output.height) == (1280, 1817)
    assert output.regions
    for region in output.regions:
        assert all(0 <= x <= 1 and 0 <= y <= 1 for x, y in region.polygon)


def test_invalid_component_is_a_classified_ocr_failure():
    # A mask polygon that leaves the unit square is a classified adapter
    # failure, never the geometry module's bare ValueError.
    with pytest.raises(InvalidGeometryError):
        _normalize_component(
            ((0.0, 0.0), (1200.0, 0.0), (1200.0, 10.0), (0.0, 10.0)),
            mask_width=COMIC_INPUT_SIZE,
            mask_height=COMIC_INPUT_SIZE,
        )
    assert issubclass(InvalidGeometryError, OcrError)
