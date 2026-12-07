"""Verified LaMa asset resolution from the runtime, never a download.

The catalog admits ``lama-onnx`` (Apache-2.0, controlled ONNX export of
advimman/lama) with a single ``model.onnx`` member. This module maps that catalog
id to the installed members directory and proves the weight matches its catalog
SHA-256. A missing or tampered weight raises ``MissingModelError`` so the caller
pauses; the adapter never fetches or imports an untrusted path. The catalog
restriction "invoked on tile boundaries" is honoured by the tile loop in
``lama.py``, not here.
"""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass
from pathlib import Path

from .errors import MissingModelError

__all__ = ["LAMA_MODEL_ID", "LamaRequirement", "resolve_lama_files"]

LAMA_MODEL_ID = "lama-onnx"

# Catalog hashes from catalog/models.json. The adapter never downloads; it only
# proves the granted bytes match the admitted catalog member.
_LAMA_WEIGHT_SHA256 = (
    "aa1a97cdaaa76698dc3c4f20cb94ac3c4ccaf3dd4128eddee3914b42cdb8fcc5"
)


@dataclass(frozen=True, slots=True)
class LamaRequirement:
    """The admitted LaMa model and the member the runtime must grant."""

    model_id: str = LAMA_MODEL_ID
    weight: str = "model.onnx"
    weight_sha256: str = _LAMA_WEIGHT_SHA256


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _find_files_dir(requirement: LamaRequirement, root: Path) -> Path:
    """Map the catalog id to ``installed/<asset_id>/files`` under the models root."""

    installed_root = root / "installed"
    if not installed_root.is_dir():
        raise MissingModelError(requirement.model_id)
    for asset_dir in installed_root.iterdir():
        if not asset_dir.is_dir():
            continue
        manifest_path = asset_dir / "manifest.json"
        if not manifest_path.is_file():
            continue
        try:
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError, UnicodeDecodeError):
            continue
        if not isinstance(manifest, dict):
            continue
        if manifest.get("id") != requirement.model_id:
            continue
        return asset_dir / "files"
    raise MissingModelError(requirement.model_id)


def resolve_lama_files(requirement: LamaRequirement, root: Path) -> Path:
    """Return the verified ``model.onnx`` path for the granted models root."""

    directory = _find_files_dir(requirement, root)
    candidate = directory / requirement.weight
    if not candidate.is_file():
        raise MissingModelError(requirement.model_id)
    if _sha256(candidate) != requirement.weight_sha256:
        raise MissingModelError(requirement.model_id)
    return candidate
