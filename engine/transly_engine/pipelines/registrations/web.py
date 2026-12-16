"""Delivered web routes for the `web_link` pipeline.

`resolve_link`, `extract_web` and `fetch_images` run the real web capability in
Python. The frozen unit contract carries no payload, so the URL and the fixture
name arrive through the workspace manifest the Job layer materializes
(``web-<job>.json``); the engine resolves the URL, validates every hop, extracts
the ordered body through Trafilatura (rendering JavaScript pages in a fresh
isolated context when the static body is empty), and downloads the body images.
A refused URL is a classified ``CapabilityFailure`` carrying its ``WEB_*`` code,
never a retryable ``ENGINE_NOT_READY``; a login wall or a missing browser is a
``CapabilityUnavailable`` pause, never a fabricated body; a failed image records
an ``ASSET_MISSING`` warning and the body survives.

The synthetic seam is enabled only by the explicit ``--test-fixtures <dir>``
engine argument (``transly_engine.web.fixtures``); a product launch cannot switch
it on by accident.
"""

from __future__ import annotations

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable
from transly_engine.web.errors import (
    BrowserNotFoundError,
    ExtractionError,
    ImageFetchError,
    LoginWallError,
    PrivateTargetError,
    UrlValidationError,
    WebError,
)
from transly_engine.web.fixtures import test_fixtures_dir
from transly_engine.web.pipeline import (
    build_fixture_seams,
    run_extract_web,
    run_fetch_images,
    run_resolve_link,
)
from transly_engine.web.types import WebDocument, redact_query

__all__ = ["ROUTES", "extract_web", "fetch_images", "resolve_link"]

_MANIFEST_FILE = "web-{job_id}.json"


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _workspace() -> Path:
    value = _env("TRANSLY_WORKSPACE")
    if not value:
        raise CapabilityUnavailable("web workspace is not granted by the runtime")
    return Path(value)


def _manifest(context: Any) -> dict[str, Any]:
    workspace = _workspace()
    path = workspace / _MANIFEST_FILE.format(job_id=context.job_id)
    if not path.is_file():
        raise CapabilityUnavailable("web manifest is not granted by the runtime")
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise CapabilityUnavailable(f"web manifest is unreadable: {error}") from error
    if not isinstance(data, dict):
        raise CapabilityUnavailable("web manifest must be an object")
    url = data.get("url")
    if not isinstance(url, str) or not url:
        raise CapabilityUnavailable("web manifest has no url")
    return data


def _seams(context: Any) -> tuple[dict[str, Any] | None, str]:
    manifest = _manifest(context)
    url = manifest["url"]
    fixture = manifest.get("fixture")
    fixtures_dir = test_fixtures_dir()
    if fixtures_dir is not None:
        if not isinstance(fixture, str) or not fixture:
            raise CapabilityUnavailable("web manifest has no fixture name")
        return build_fixture_seams(fixtures_dir, fixture), url
    return None, url


def _write_result(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _workspace()
    workspace.mkdir(parents=True, exist_ok=True)
    target = workspace / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def _classify(error: WebError) -> CapabilityUnavailable:
    return CapabilityUnavailable(str(error), component=component_of(error))


def _reject(error: UrlValidationError | PrivateTargetError) -> CapabilityFailure:
    """A refused link is deterministic: the user edits the URL, nothing retries.

    ``domain_code`` names the exact rule (query, fragment, private target, ...)
    so the Job layer can show actionable copy instead of ``MODEL_UNAVAILABLE``.
    """

    return CapabilityFailure(error.code.value, retryable=False)


def resolve_link(context: Any) -> Mapping[str, Any]:
    """Validate the public URL and every redirect hop."""

    seams, url = _seams(context)
    try:
        canonical = run_resolve_link(
            url,
            resolver=seams["resolver"] if seams else None,
            fetcher=seams["fetcher"] if seams else None,
        )
    except (UrlValidationError, PrivateTargetError) as error:
        raise _reject(error) from error
    _write_result(
        context,
        "resolve_link",
        {
            "canonical_url": canonical.url,
            "scheme": canonical.scheme,
            "host": canonical.host,
            "port": canonical.port,
            "path": canonical.path,
        },
    )
    return {}


def extract_web(context: Any) -> Mapping[str, Any]:
    """Extract the ordered body, rendering JavaScript pages when needed."""

    seams, url = _seams(context)
    try:
        document = run_extract_web(
            url,
            fetch_html=seams["fetch_html"] if seams else None,
            extract=seams["extract"] if seams else None,
            render=seams["render"] if seams else None,
        )
    except (LoginWallError, BrowserNotFoundError, ExtractionError) as error:
        raise _classify(error) from error
    except WebError as error:
        raise _classify(error) from error
    _write_result(context, "extract_web", document.as_dict())
    return {}


def fetch_images(context: Any) -> Mapping[str, Any]:
    """Download the body images named by the previous extraction stage."""

    workspace = _workspace()
    result_path = workspace / f"extract_web-{context.job_id}.json"
    if not result_path.is_file():
        raise CapabilityUnavailable("extract_web has not produced a body")
    try:
        payload = json.loads(result_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise CapabilityUnavailable(f"extract_web result is unreadable: {error}") from error
    if not isinstance(payload, dict):
        raise CapabilityUnavailable("extract_web result must be an object")
    _, url = _seams(context)
    fixture = test_fixtures_dir()
    downloader = None
    if fixture is not None:
        manifest = _manifest(context)
        seam = build_fixture_seams(fixture, manifest.get("fixture", "images"))
        downloader = seam["downloader"]
    document = _document(payload, url)
    downloaded, failed = run_fetch_images(
        document,
        downloader=downloader,
        referer=document.url,
    )
    _write_result(
        context,
        "fetch_images",
        {
            "downloaded": [
                {
                    "src": redact_query(image.src),
                    "content_type": image.content_type,
                    "byte_size": len(image.bytes),
                }
                for image in downloaded
            ],
            "failed": [redact_query(source) for source in failed],
            "warnings": [
                {"code": "ASSET_MISSING", "message": redact_query(source)}
                for source in failed
            ],
        },
    )
    return {}


def _document(payload: dict, url: str) -> WebDocument:
    from transly_engine.web.types import WebUnit

    raw = payload.get("units", []) if isinstance(payload, dict) else []
    units = tuple(
        WebUnit(
            ordinal=index,
            kind=unit.get("kind", "paragraph"),
            text=unit.get("text", ""),
            dom_path=unit.get("dom_path", "body"),
            level=unit.get("level"),
            list_ordered=unit.get("list_ordered"),
            list_index=unit.get("list_index"),
            row=unit.get("row"),
            column=unit.get("column"),
            image_src=unit.get("image_src"),
            image_alt=unit.get("image_alt"),
            image_title=unit.get("image_title"),
        )
        for index, unit in enumerate(raw)
        if isinstance(unit, dict)
    )
    return WebDocument(
        url=payload.get("url") or url,
        title=payload.get("title", ""),
        language=payload.get("language", "und"),
        units=units,
        rendered=bool(payload.get("rendered", False)),
    )


ROUTES = (
    Route(
        pipeline="web_link",
        stage="resolve_link",
        input_subtype="web",
        output_format="none",
        handler=resolve_link,
    ),
    Route(
        pipeline="web_link",
        stage="extract_web",
        input_subtype="web",
        output_format="none",
        handler=extract_web,
    ),
    Route(
        pipeline="web_link",
        stage="fetch_images",
        input_subtype="web",
        output_format="none",
        handler=fetch_images,
    ),
)
