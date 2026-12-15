"""Verified model-asset resolution from the runtime, never a download.

The runtime grants the models root (``appLocalDataDir/models``) that already
contains the admitted models. The Rust installer (``design/16`` §1) writes each
model as ``installed/<asset_id>/manifest.json`` plus its members under
``installed/<asset_id>/files/<member path>``; the catalog ``id`` is the
``manifest.id``. This module only maps a catalog id to that installed directory
and proves the required members match their catalog SHA-256. It never fetches,
extracts or imports an untrusted path, and a missing or tampered weight raises
``MissingModelError`` so the caller pauses.

Layout under the granted root: ``<root>/installed/<asset_id>/files/<member path>``.
"""

from __future__ import annotations

import hashlib
import json
import os
from dataclasses import dataclass
from pathlib import Path

from .errors import MissingModelError

__all__ = ["MODEL_IDS", "ModelAssets", "ModelRequirement", "resolve_model_assets"]


@dataclass(frozen=True, slots=True)
class ModelRequirement:
    """One admitted model and the files (with SHA-256) a runtime needs."""

    model_id: str
    files: tuple[tuple[str, str], ...]  # (relative path, sha256)


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _find_files_dir(requirement: ModelRequirement, root: Path) -> Path:
    """Map a catalog id to ``installed/<asset_id>/files`` under the models root.

    The asset id is a UUID minted at install time, so the adapter cannot know it
    ahead of time. It scans the receipts' ``manifest.json`` for the catalog id
    and returns the matching members directory. An absent or malformed receipt
    is a missing model, never a best-effort path guess.
    """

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


def _verify(requirement: ModelRequirement, root: Path) -> Path:
    directory = _find_files_dir(requirement, root)
    for relative, expected in requirement.files:
        candidate = directory / relative
        if not candidate.is_file():
            raise MissingModelError(requirement.model_id)
        if _sha256(candidate) != expected:
            raise MissingModelError(requirement.model_id)
    return directory


# Catalog hashes from catalog/models.json; the adapter never downloads, it only
# proves the granted bytes match the admitted catalog.
COMIC_DETECTOR = ModelRequirement(
    model_id="comic-text-detector-onnx",
    files=(
        (
            "comic-text-detector.onnx",
            "1a86ace74961413cbd650002e7bb4dcec4980ffa21b2f19b86933372071d718f",
        ),
    ),
)
MANGA_OCR = ModelRequirement(
    model_id="manga-ocr-base",
    files=(
        (
            "model.safetensors",
            "0258ed554abde341ef9568c05e6de145a2c3cb480170dee7b5fddc48aa3e2859",
        ),
        (
            "config.json",
            "8c0e395de8fa699daaac21aee33a4ba9bd1309cfbff03147813d2a025f39f349",
        ),
        (
            "tokenizer_config.json",
            "d775ad1deac162dc56b84e9b8638f95ed8a1f263d0f56f4f40834e26e205e266",
        ),
    ),
)
RAPID_OCR = ModelRequirement(
    model_id="rapidocr-ppocrv5-onnx",
    files=(
        (
            "det/inference.onnx",
            "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
        ),
        (
            "rec/inference.onnx",
            "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
        ),
        (
            "rec/inference.yml",
            "5dfeb2777f6d0db8177d8128a8acfcf6e6276dc4ac73ea3bf0dc06d6a5e85d8e",
        ),
    ),
)

MODEL_IDS = frozenset(
    {COMIC_DETECTOR.model_id, MANGA_OCR.model_id, RAPID_OCR.model_id}
)


@dataclass(frozen=True, slots=True)
class ModelAssets:
    """The verified asset set for one OCR run."""

    root: Path
    detector: ModelRequirement = COMIC_DETECTOR
    manga_ocr: ModelRequirement = MANGA_OCR
    rapid_ocr: ModelRequirement = RAPID_OCR

    def files_dir(self, requirement: ModelRequirement) -> Path:
        """Resolve one requirement's installed members directory.

        This only maps the catalog id to ``installed/<asset_id>/files``; hash
        verification is the ``require_*`` entry point, which the adapters call
        before touching any file here.
        """

        return _find_files_dir(requirement, self.root)

    def require_manga(self) -> None:
        _verify(self.manga_ocr, self.root)

    def require_detector(self) -> None:
        _verify(self.detector, self.root)

    def require_rapid_ocr(self) -> None:
        _verify(self.rapid_ocr, self.root)


def resolve_model_assets(root: Path) -> ModelAssets:
    """Build the verified asset view for a granted models root.

    An empty or missing directory still resolves: the per-model ``require_*``
    checks then raise ``MissingModelError``, which the caller maps to a pause.
    """

    if not isinstance(root, Path):
        root = Path(root)
    if not os.path.isabs(root):
        root = root.resolve()
    return ModelAssets(root=root)
