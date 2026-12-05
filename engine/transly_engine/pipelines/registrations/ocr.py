"""Delivered OCR routes for the `capture` pipeline.

`detect_text` and `ocr` run the real OCR adapter in Python. The adapter resolves
model assets from the directory the runtime grants through ``TRANSLY_MODEL_ASSETS``
and never downloads; a missing required weight raises ``CapabilityUnavailable``
so the protocol worker classifies the pause instead of fabricating a region or a
translation. Low confidence and empty recognition keep the original image and
attach a warning; they never become an empty success.

The frozen ``UnitOutput`` for non-translate/non-segment stages is ``Empty``, so a
handler returns ``{}`` and writes its structured result to the granted workspace
(``TRANSLY_WORKSPACE``) for the downstream segment stage and for the driver's
evidence. The synthetic fixture seam (``TRANSLY_OCR_FIXTURE``) exercises the full
pipeline without redistributed weights.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.ocr import (
    DetectorOutput,
    OcrPageResult,
    MissingModelError,
    resolve_model_assets,
    run_detect_text,
    run_ocr,
)
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.errors import CapabilityUnavailable

__all__ = ["ROUTES", "detect_text", "ocr"]


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _resolve(context: Any) -> tuple[Path, Path | None]:
    """Resolve the granted image path and optional fixture seam."""

    image = _env("TRANSLY_OCR_IMAGE")
    if not image:
        raise CapabilityUnavailable("OCR image path is not granted by the runtime")
    fixture = _env("TRANSLY_OCR_FIXTURE")
    return Path(image), Path(fixture) if fixture else None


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
    except MissingModelError as error:
        raise CapabilityUnavailable(str(error)) from error
    _write_result(context, "detect_text", _page_of_detection(output))
    return {}


def ocr(context: Any) -> Mapping[str, Any]:
    """Run detection and recognition, persist ordered blocks, return ``Empty``."""

    image, fixture = _resolve(context)
    try:
        result: OcrPageResult = run_ocr(
            image, model_assets=_model_assets(), fixture_path=fixture
        )
    except MissingModelError as error:
        raise CapabilityUnavailable(str(error)) from error
    _write_result(context, "ocr", result.as_dict())
    return {}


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
