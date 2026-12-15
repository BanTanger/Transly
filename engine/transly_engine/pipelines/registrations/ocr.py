"""Delivered OCR routes for the `capture` pipeline.

`detect_text` and `ocr` run the real OCR adapter in Python. The granted page
image arrives through the closed ``OcrUnit`` stage payload (``image_path``); the
adapter resolves model assets from the models root the runtime grants through
``TRANSLY_MODEL_ASSETS`` and never downloads. A missing required weight raises
``CapabilityUnavailable`` so the protocol worker classifies the pause instead of
fabricating a region or a translation. A missing inference runtime raises
``DependencyError`` (distinct from a missing model); both are re-raised as
``CapabilityUnavailable`` carrying the missing component name, so a packaging
defect never reaches the worker as an unclassified ``ENGINE_CRASHED``. A detector
region that is not a valid normalized polygon raises ``InvalidGeometryError``;
the handlers re-raise it as ``DispatchContractError``, the worker's explicit
"output violates the frozen unit contract" failure, so a bad mask is a classified
failure and never a crash no one can name. A page the adapter cannot decode
raises ``UnsupportedImageError``; the handlers re-raise it as
``CapabilityFailure("IMG_UNSUPPORTED_FORMAT", retryable=False)``, a deterministic
input rejection the worker carries across the boundary instead of a retryable
``ENGINE_CRASHED`` that can never succeed. Detector inference failures use
``IMG_INFERENCE_FAILED`` with the same no-retry policy. Low confidence and empty recognition
keep the original image and attach a warning that the stage result returns to the
Job; they never become an empty success.

The synthetic fixture seam is enabled only by the explicit ``--test-fixtures``
engine argument (see ``transly_engine.ocr.fixtures``); the inherited
``TRANSLY_OCR_FIXTURE`` environment variable is ignored, so a product launch
cannot switch on the seam by accident.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.ocr import (
    DependencyError,
    DetectorInferenceError,
    DetectorOutput,
    InvalidGeometryError,
    OcrPageResult,
    MissingModelError,
    UnsupportedImageError,
    resolve_model_assets,
    run_detect_text,
    run_ocr,
)
from transly_engine.ocr.fixtures import test_fixtures_dir
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import (
    CapabilityFailure,
    CapabilityUnavailable,
    DispatchContractError,
)

__all__ = ["ROUTES", "detect_text", "ocr"]


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _resolve(context: Any) -> tuple[Path, Path | None]:
    """Resolve the granted image path and the argv-gated fixture seam.

    The image path arrives through the closed ``OcrUnit`` stage payload (the
    Rust host resolved it from the per-Job file grant); a missing path is a
    classified ``CapabilityUnavailable``, never a fallback to process env.
    """

    payload = getattr(context, "payload", None)
    image = payload.get("image_path") if isinstance(payload, Mapping) else None
    if not image or not isinstance(image, str):
        raise CapabilityUnavailable("OCR image path is not granted by the runtime")
    fixture: Path | None = None
    fixtures_dir = test_fixtures_dir()
    if fixtures_dir is not None:
        fixture = fixtures_dir / f"{Path(image).stem}.detector.json"
    return Path(image), fixture


def _model_assets() -> Any:
    root = _env("TRANSLY_MODEL_ASSETS")
    return resolve_model_assets(Path(root) if root else Path("."))


def _write_result(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _env("TRANSLY_WORKSPACE")
    if not workspace:
        return
    directory = Path(workspace)
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def _page_of_detection(output: DetectorOutput) -> dict[str, Any]:
    return {
        "width": output.width,
        "height": output.height,
        "reading_direction": output.reading_direction,
        "source_lang": output.source_lang,
        "regions": [
            {
                "polygon": [list(point) for point in region.polygon],
                "confidence": region.confidence,
                "panel": region.panel,
                "bubble": region.bubble,
                "line": region.line,
            }
            for region in output.regions
        ],
    }


def detect_text(context: Any) -> Mapping[str, Any]:
    """Run detection and persist the normalized regions for the driver."""

    image, fixture = _resolve(context)
    try:
        output = run_detect_text(
            image, model_assets=_model_assets(), fixture_path=fixture
        )
    except (MissingModelError, DependencyError) as error:
        raise CapabilityUnavailable(str(error), component=component_of(error)) from error
    except UnsupportedImageError as error:
        raise CapabilityFailure("IMG_UNSUPPORTED_FORMAT", retryable=False) from error
    except DetectorInferenceError as error:
        raise CapabilityFailure("IMG_INFERENCE_FAILED", retryable=False) from error
    except InvalidGeometryError as error:
        raise DispatchContractError(str(error)) from error
    _write_result(context, "detect_text", _page_of_detection(output))
    return {"warnings": []}


def ocr(context: Any) -> Mapping[str, Any]:
    """Run detection and recognition, persist ordered blocks, return warnings.

    Every non-fatal observation (low confidence, empty recognition) reaches the
    Job through the returned ``warnings`` field, never only a workspace file.
    """

    image, fixture = _resolve(context)
    try:
        result: OcrPageResult = run_ocr(
            image, model_assets=_model_assets(), fixture_path=fixture
        )
    except (MissingModelError, DependencyError) as error:
        raise CapabilityUnavailable(str(error), component=component_of(error)) from error
    except UnsupportedImageError as error:
        raise CapabilityFailure("IMG_UNSUPPORTED_FORMAT", retryable=False) from error
    except DetectorInferenceError as error:
        raise CapabilityFailure("IMG_INFERENCE_FAILED", retryable=False) from error
    except InvalidGeometryError as error:
        raise DispatchContractError(str(error)) from error
    _write_result(context, "ocr", result.as_dict())
    return {
        "warnings": [
            {"code": warning.code, "message": warning.message}
            for warning in result.warnings
        ]
    }


ROUTES = (
    Route(
        pipeline="capture",
        stage="detect_text",
        input_subtype="page",
        output_format="none",
        handler=detect_text,
    ),
    Route(
        pipeline="capture",
        stage="ocr",
        input_subtype="page",
        output_format="none",
        handler=ocr,
    ),
)
