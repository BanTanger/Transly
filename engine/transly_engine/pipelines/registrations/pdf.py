"""Delivered PDF routes for the `capture` pipeline: render_pages.

`render_pages` runs the real PDF capability through pypdfium2 (render),
pdfplumber (text-layer extraction) and pypdf (assembly) — never PyMuPDF. The
granted source PDF path arrives through the workspace manifest ``pdf-<job>.json``
that the Job layer materializes from the per-Job file grant; the engine resolves
it from ``TRANSLY_WORKSPACE`` and classifies each page, normalizes coordinates
and assembles cross-page sentences. A missing PDF library is a classified
``CapabilityUnavailable`` pause; an unopenable source is a classified failure,
never an empty success. The translated-PDF assembly only runs when a translation
map is supplied, and the map is honoured only under the explicit
``--test-fixtures`` seam, so a product launch can never switch it on by accident.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.pdf import (
    DependencyError,
    MissingModelError,
    UnsupportedPdfError,
    run_render_pages,
)
from transly_engine.pdf.fixtures import test_fixtures_dir, write_ocr_fixture
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import CapabilityUnavailable

__all__ = ["ROUTES", "render_pages"]

_MANIFEST_FILE = "pdf-{job_id}.json"


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _workspace() -> Path:
    value = _env("TRANSLY_WORKSPACE")
    if not value:
        raise CapabilityUnavailable("PDF workspace is not granted by the runtime")
    return Path(value)


def _read_manifest(workspace: Path, job_id: str) -> dict[str, Any]:
    path = workspace / _MANIFEST_FILE.format(job_id=job_id)
    if not path.is_file():
        raise CapabilityUnavailable("PDF source manifest is not granted by the runtime")
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise CapabilityUnavailable(f"PDF source manifest is unreadable: {error}") from error
    if not isinstance(data, dict):
        raise CapabilityUnavailable("PDF source manifest must be an object")
    return data


def _pdf_path(manifest: Mapping[str, Any]) -> Path:
    value = manifest.get("pdf_path")
    if not isinstance(value, str) or not value:
        raise CapabilityUnavailable("PDF source manifest has no granted pdf_path")
    path = Path(value)
    if not path.is_file():
        raise CapabilityUnavailable(f"granted PDF source is missing: {value}")
    return path


def _translations(manifest: Mapping[str, Any]) -> dict[str, str] | None:
    """The fixture translation map, honoured only under the test seam."""

    if test_fixtures_dir() is None:
        return None
    value = manifest.get("translations")
    if not isinstance(value, dict):
        return None
    return {
        str(locator): str(text) for locator, text in value.items() if text
    }


def _model_assets_root() -> Path:
    value = _env("TRANSLY_MODEL_ASSETS")
    return Path(value) if value else Path(".")


def _ocr_fixture() -> Path | None:
    """The synthetic OCR detector fixture, written only under the test seam."""

    directory = test_fixtures_dir()
    if directory is None:
        return None
    return write_ocr_fixture(directory)


def _write_result(context: Any, payload: Mapping[str, Any]) -> None:
    workspace = _workspace()
    workspace.mkdir(parents=True, exist_ok=True)
    target = workspace / f"render_pages-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def render_pages(context: Any) -> Mapping[str, Any]:
    """Classify, extract, normalize and assemble the granted PDF, then persist."""

    workspace = _workspace()
    manifest = _read_manifest(workspace, context.job_id)
    pdf_path = _pdf_path(manifest)
    # Each Job gets its own output directory: several PDF Jobs share one
    # workspace in the developer driver, and a fixed `translated.pdf` (plus the
    # per-page renders and overlays) would otherwise overwrite the previous
    # Job's artifacts. The result artifact stays at the workspace root, keyed by
    # Job id.
    output_dir = workspace / f"pdf-{context.job_id}"
    try:
        result = run_render_pages(
            pdf_path,
            output_dir,
            translations=_translations(manifest),
            model_assets_root=_model_assets_root(),
            ocr_fixture=_ocr_fixture(),
            progress=getattr(context, "report_progress", None),
        )
    except (MissingModelError, DependencyError) as error:
        # OCR weights and the inference runtime are installable, so the
        # component crosses the boundary for the worker's auto-install retry.
        raise CapabilityUnavailable(
            str(error), component=component_of(error)
        ) from error
    except UnsupportedPdfError as error:
        raise CapabilityUnavailable(str(error)) from error
    _write_result(context, result.as_dict())
    # The render_pages unit contract returns an empty payload; the page
    # classification, cross-page assembly and warnings live in the workspace
    # artifact the downstream stages consume.
    return {}


ROUTES = (
    Route(
        pipeline="capture",
        stage="render_pages",
        input_subtype="page",
        output_format="none",
        handler=render_pages,
    ),
)
