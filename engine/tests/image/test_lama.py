"""LaMa tile orchestration and the real-adapter failure paths."""

from __future__ import annotations

from pathlib import Path

import numpy as np
import pytest

from transly_engine.image.errors import DependencyError, MissingModelError
from transly_engine.image.lama import LamaInpainter, tile_repair
from transly_engine.image.model_assets import LamaRequirement, resolve_lama_files


def _inpaint_fill(image, mask, fill=128):
    result = image.copy()
    result[mask] = fill
    return result


def test_tile_repair_repairs_only_masked_pixels():
    image = np.full((40, 40, 3), 200, dtype=np.uint8)
    image[10:30, 10:30] = (10, 10, 10)
    mask = np.zeros((40, 40), dtype=bool)
    mask[10:30, 10:30] = True
    out = tile_repair(image, mask, lambda im, m: _inpaint_fill(im, m, fill=150))
    assert out[20, 20].tolist() == [150, 150, 150]  # inpainted
    assert out[5, 5].tolist() == [200, 200, 200]  # untouched
    assert out[5, 20].tolist() == [200, 200, 200]  # untouched


def test_tile_repair_copies_image_when_mask_is_empty():
    image = np.arange(60, dtype=np.uint8).reshape(10, 6, 1).repeat(3, axis=-1)
    mask = np.zeros((10, 6), dtype=bool)
    out = tile_repair(image, mask, _inpaint_fill)
    assert np.array_equal(out, image)


def test_tile_repair_enforces_8_aligned_tiles():
    # A mask that spans many tiles exercises the alignment and stitching path.
    image = np.full((128, 128, 3), 200, dtype=np.uint8)
    mask = np.zeros((128, 128), dtype=bool)
    mask[4:124, 4:124] = True
    calls = []

    def counting(im, m):
        assert im.shape[0] % 8 == 0 and im.shape[1] % 8 == 0
        calls.append(1)
        return _inpaint_fill(im, m, fill=150)

    tile_repair(image, mask, counting, tile_size=64, overlap=16)
    assert len(calls) >= 4  # the masked area spans more than one tile


def test_tile_repair_rejects_shape_mismatch():
    image = np.zeros((20, 20, 3), dtype=np.uint8)
    mask = np.zeros((30, 30), dtype=bool)
    with pytest.raises(ValueError):
        tile_repair(image, mask, _inpaint_fill)


def test_missing_lama_weight_is_classified(tmp_path):
    with pytest.raises(MissingModelError):
        resolve_lama_files(LamaRequirement(), tmp_path)


def test_missing_onnxruntime_is_a_dependency_error(tmp_path, monkeypatch):
    # Simulate an absent runtime by making the import raise ImportError.
    import builtins

    real_import = builtins.__import__

    def fake_import(name, *args, **kwargs):
        if name == "onnxruntime":
            raise ImportError("onnxruntime")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", fake_import)
    with pytest.raises(DependencyError):
        LamaInpainter(Path("/nonexistent/model.onnx"))
