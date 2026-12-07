"""Verified ASR model-asset resolution from the runtime, never a download.

Mirrors ``transly_engine.ocr.model_assets``: the adapter only proves the granted
bytes match the admitted catalog. Silero VAD splits the audio; zh/yue run
``sensevoice-small-int8`` on CPU and every other language runs the platform
``whisper-turbo`` variant. Only the CT2 variant has a Python runtime here
(faster-whisper); the ggml variant needs the whisper.cpp ``whisper-cli`` binary,
which the engine does not bundle, so a ggml-only install is a missing runtime.
Real weights are not redistributed, so a missing model raises
``MissingModelError`` here and the driver classifies the pause instead of
fabricating a transcript.
"""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass
from pathlib import Path

from .errors import MissingModelError

__all__ = [
    "MODEL_IDS",
    "SENSEVOICE",
    "SILERO_VAD",
    "SILERO_VAD_GGML",
    "TURBO_CT2",
    "TURBO_GGML",
    "ModelAssets",
    "ModelRequirement",
    "TurboAssets",
    "resolve_model_assets",
]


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

    The asset id is minted at install time, so the adapter cannot know it ahead
    of time. It scans the receipts' ``manifest.json`` for the catalog id and
    returns the matching members directory. An absent or malformed receipt is a
    missing model, never a best-effort path guess.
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
SILERO_VAD = ModelRequirement(
    model_id="silero-vad-onnx",
    files=(
        (
            "onnx/model_int8.onnx",
            "90b026c95f054d59d7bf79387b0ed93c8950f35a4d8b741cd78d4bb23a7d2776",
        ),
    ),
)
SILERO_VAD_GGML = ModelRequirement(
    model_id="silero-vad-ggml",
    files=(
        (
            "ggml-silero-v5.1.2.bin",
            "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
        ),
    ),
)
SENSEVOICE = ModelRequirement(
    model_id="sensevoice-small-int8",
    files=(
        (
            "model.int8.onnx",
            "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51",
        ),
        (
            "tokens.txt",
            "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
        ),
    ),
)
TURBO_GGML = ModelRequirement(
    model_id="whisper-turbo-ggml",
    files=(
        (
            "ggml-large-v3-turbo.bin",
            "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
        ),
    ),
)
TURBO_CT2 = ModelRequirement(
    model_id="whisper-turbo-ct2",
    files=(
        (
            "model.bin",
            "e76620f83d5f5b69efd3d87e3dc180c1bd21df9fbebacfd4335e5e1efcc018da",
        ),
        (
            "config.json",
            "b0253ea6c0d3bea6b1e19e91a02acfd3b53f4467362efcb5a3e6b16c9b3a9b7e",
        ),
        (
            "tokenizer.json",
            "297b13372ac43916285644fb9687add3cc62ee2a1adb60da3dc25cc94c1871fd",
        ),
        (
            "vocabulary.json",
            "c69260f2ab26d659b7c398f9a2b2b48ed0df16c3b47d7326782fd9cba71690c1",
        ),
    ),
)

MODEL_IDS = frozenset(
    {
        SILERO_VAD.model_id,
        SILERO_VAD_GGML.model_id,
        SENSEVOICE.model_id,
        TURBO_GGML.model_id,
        TURBO_CT2.model_id,
    }
)


@dataclass(frozen=True, slots=True)
class TurboAssets:
    """One resolved turbo variant: the runtime kind and its verified members.

    ``variant`` is ``"ct2"`` (runs through faster-whisper) or ``"ggml"`` (needs
    the whisper.cpp ``whisper-cli`` binary, which the engine does not bundle).
    ``vad_dir`` is the Silero VAD dependency the variant declares in the catalog:
    onnx for CT2, ggml for ggml.
    """

    variant: str
    model_dir: Path
    vad_dir: Path


@dataclass(frozen=True, slots=True)
class ModelAssets:
    """The verified asset set for one ASR run."""

    root: Path
    silero_vad: ModelRequirement = SILERO_VAD
    silero_vad_ggml: ModelRequirement = SILERO_VAD_GGML
    sensevoice: ModelRequirement = SENSEVOICE
    turbo_ggml: ModelRequirement = TURBO_GGML
    turbo_ct2: ModelRequirement = TURBO_CT2

    def require_vad(self) -> Path:
        return _verify(self.silero_vad, self.root)

    def require_sensevoice(self) -> Path:
        _verify(self.silero_vad, self.root)
        return _verify(self.sensevoice, self.root)

    def require_turbo(self) -> TurboAssets:
        """Resolve the turbo variant the engine runtime can actually run.

        Only the CT2 variant has a runtime here (faster-whisper). The ggml
        variant needs the whisper.cpp ``whisper-cli`` binary, which the engine
        does not bundle, so a ggml-only install is classified as a missing
        runtime by the transcribe adapter, never handed to CTranslate2. The VAD
        dependency follows the catalog per variant: CT2 pairs with the ONNX
        Silero VAD, ggml with the ggml Silero VAD.
        """

        try:
            ct2_dir = _verify(self.turbo_ct2, self.root)
        except MissingModelError:
            ct2_dir = None
        if ct2_dir is not None:
            return TurboAssets(
                variant="ct2",
                model_dir=ct2_dir,
                vad_dir=_verify(self.silero_vad, self.root),
            )
        try:
            ggml_dir = _verify(self.turbo_ggml, self.root)
        except MissingModelError:
            raise MissingModelError(self.turbo_ct2.model_id)
        return TurboAssets(
            variant="ggml",
            model_dir=ggml_dir,
            vad_dir=_verify(self.silero_vad_ggml, self.root),
        )


def resolve_model_assets(root: Path) -> ModelAssets:
    """Build the verified asset view for a granted models root."""

    return ModelAssets(root=root)
