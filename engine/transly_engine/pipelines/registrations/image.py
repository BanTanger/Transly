"""Delivered image routes for the `capture` pipeline: repair, typeset, export.

The frozen unit contract carries no image payload, so the image stages run on the
page state the Job layer materialized into the workspace: ``page-<job>.json``
names the granted image, its OCR blocks, per-block translations and the
keyword-blocked decision. ``repair_image`` erases translated text (color sampling
for flat bubbles, LaMa tiles for textured ones) and writes the clean plate;
``typeset`` renders CJK text with kinsoku and font fitting and writes the QA
issues; ``export`` writes png/webp/pdf. A missing LaMa weight is a classified
``CapabilityUnavailable`` pause, never a color-fill fallback; a stage result that
violates the frozen contract is a ``DispatchContractError``.

The synthetic page and inpainter seam is enabled only by the explicit
``--test-fixtures <dir>`` engine argument (``transly_engine.image.fixtures``); a
product launch cannot switch it on by accident.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.image import (
    DependencyError,
    FontError,
    ImageBlock,
    MissingModelError,
    PageInput,
    bundled_font_dir,
    run_export,
    run_repair_image,
    run_typeset,
)
from transly_engine.image.fixtures import (
    synthesize_page,
    synthetic_inpainter,
    test_fixtures_dir,
)
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import CapabilityUnavailable

__all__ = ["ROUTES", "export", "repair_image", "typeset"]

_PAGE_FILE = "page-{job_id}.json"


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _workspace() -> Path:
    value = _env("TRANSLY_WORKSPACE")
    if not value:
        raise CapabilityUnavailable("image workspace is not granted by the runtime")
    return Path(value)


def _model_assets_root() -> Path:
    value = _env("TRANSLY_MODEL_ASSETS")
    return Path(value) if value else Path(".")


def _read_manifest(workspace: Path, job_id: str) -> dict[str, Any] | None:
    path = workspace / _PAGE_FILE.format(job_id=job_id)
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise CapabilityUnavailable(f"image page manifest is unreadable: {error}") from error
    if not isinstance(data, dict):
        raise CapabilityUnavailable("image page manifest must be an object")
    return data


def _page_from_manifest(manifest: Mapping[str, Any]) -> PageInput:
    image = manifest.get("image_path")
    if not isinstance(image, str) or not image:
        raise CapabilityUnavailable("image page manifest has no granted image_path")
    width = manifest.get("width")
    height = manifest.get("height")
    if not isinstance(width, int) or not isinstance(height, int) or width <= 0 or height <= 0:
        raise CapabilityUnavailable("image page manifest has no valid width/height")
    raw_blocks = manifest.get("blocks")
    if not isinstance(raw_blocks, list):
        raise CapabilityUnavailable("image page manifest has no blocks array")
    blocks = tuple(_block(entry) for entry in raw_blocks)
    return PageInput(image_path=Path(image), width=width, height=height, blocks=blocks)


def _block(entry: Mapping[str, Any]) -> ImageBlock:
    def missing(field: str) -> CapabilityUnavailable:
        return CapabilityUnavailable(f"image block has no {field}")

    locator = entry.get("locator")
    source = entry.get("source_text")
    translation = entry.get("translation")
    polygon = entry.get("polygon")
    bbox = entry.get("bbox")
    writing_mode = entry.get("writing_mode")
    if not isinstance(locator, str) or not locator:
        raise missing("locator")
    if not isinstance(source, str):
        raise missing("source_text")
    if not isinstance(translation, str):
        raise missing("translation")
    if not isinstance(polygon, list) or not polygon:
        raise missing("polygon")
    if not isinstance(bbox, list) or len(bbox) != 4:
        raise missing("bbox")
    if not isinstance(writing_mode, str) or not writing_mode:
        raise missing("writing_mode")
    normalized = tuple(
        (float(point[0]), float(point[1])) for point in polygon if isinstance(point, list)
    )
    if len(normalized) != len(polygon):
        raise CapabilityUnavailable("image block polygon has an invalid point")
    return ImageBlock(
        locator=locator,
        source_text=source,
        translation=translation,
        polygon=normalized,
        bbox=(float(bbox[0]), float(bbox[1]), float(bbox[2]), float(bbox[3])),
        writing_mode=writing_mode,
        keyword_blocked=bool(entry.get("keyword_blocked", False)),
    )


def _resolve_page(context: Any) -> PageInput:
    """Resolve the page for one image stage.

    With the fixture seam active and a manifest ``kind``, the page is synthesized
    deterministically (solid or textured); otherwise the manifest names the real
    granted image. No manifest is a classified ``CapabilityUnavailable``.
    """

    workspace = _workspace()
    manifest = _read_manifest(workspace, context.job_id)
    if manifest is None:
        raise CapabilityUnavailable("image page manifest is not granted by the runtime")
    kind = manifest.get("kind")
    fixtures_dir = test_fixtures_dir()
    if isinstance(kind, str) and fixtures_dir is not None and manifest.get("image_path") is None:
        if kind not in ("solid", "textured"):
            raise CapabilityUnavailable(f"unknown synthetic page kind {kind!r}")
        return synthesize_page(kind, workspace)
    return _page_from_manifest(manifest)


def _inpainter() -> Any | None:
    """The tile-level inpainter: the synthetic seam for tests, else real LaMa."""

    return synthetic_inpainter if test_fixtures_dir() is not None else None


def _write_result(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _workspace()
    workspace.mkdir(parents=True, exist_ok=True)
    target = workspace / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def repair_image(context: Any) -> Mapping[str, Any]:
    """Erase translated text, protect untranslated/keyword regions, write the plate."""

    page = _resolve_page(context)
    try:
        result = run_repair_image(
            page,
            model_assets_root=_model_assets_root(),
            output_dir=_workspace(),
            inpainter=_inpainter(),
        )
    except (MissingModelError, DependencyError) as error:
        raise CapabilityUnavailable(str(error), component=component_of(error)) from error
    _write_result(context, "repair_image", result.as_dict())
    return {}


def typeset(context: Any) -> Mapping[str, Any]:
    """Render translations into the clean plate and collect QA issues.

    Production typesets with a real bundled CJK font (``require_real``); a
    missing font is a classified pause, never a synthetic-font blank success.
    The synthetic metrics font stays reachable only through the explicit
    ``--test-fixtures`` seam, so a product launch cannot fall back to it.
    """

    page = _resolve_page(context)
    workspace = _workspace()
    clean_plate = workspace / f"clean-plate-{page.image_path.stem}.png"
    if not clean_plate.is_file():
        raise CapabilityUnavailable("clean plate is missing; run repair_image first")
    font_dir: Path | None = None
    require_real = True
    if test_fixtures_dir() is not None:
        font_dir = None
        require_real = False
    else:
        font_dir = bundled_font_dir()
    try:
        result = run_typeset(
            page,
            clean_plate,
            font_dir=font_dir,
            output_dir=workspace,
            require_real=require_real,
        )
    except FontError as error:
        raise CapabilityUnavailable(str(error)) from error
    _write_result(context, "typeset", result.as_dict())
    return {}


def export(context: Any) -> Mapping[str, Any]:
    """Write the rendered page as png, webp or pdf."""

    page = _resolve_page(context)
    workspace = _workspace()
    rendered = workspace / f"rendered-{page.image_path.stem}.png"
    if not rendered.is_file():
        raise CapabilityUnavailable("rendered page is missing; run typeset first")
    output_format = _output_format(context)
    try:
        path = run_export(rendered, output_format, workspace)
    except Exception as error:  # noqa: BLE001 - classified export failure
        raise CapabilityUnavailable(f"export failed: {error}") from error
    _write_result(context, "export", {"path": str(path), "format": output_format})
    return {}


def _output_format(context: Any) -> str:
    options = getattr(context, "options", None)
    if not isinstance(options, Mapping):
        return "png"
    value = options.get("output_format", "none")
    return value if isinstance(value, str) else "png"


ROUTES = (
    Route(
        pipeline="capture",
        stage="repair_image",
        input_subtype="page",
        output_format="none",
        handler=repair_image,
    ),
    Route(
        pipeline="capture",
        stage="typeset",
        input_subtype="page",
        output_format="none",
        handler=typeset,
    ),
    Route(
        pipeline="capture",
        stage="export",
        input_subtype="page",
        output_format="png",
        handler=export,
    ),
    Route(
        pipeline="capture",
        stage="export",
        input_subtype="page",
        output_format="webp",
        handler=export,
    ),
    Route(
        pipeline="capture",
        stage="export",
        input_subtype="page",
        output_format="pdf",
        handler=export,
    ),
)
