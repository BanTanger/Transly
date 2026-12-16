"""PDF registration: only the `capture` render_pages route, no fabricated capability."""

from __future__ import annotations

import types
from dataclasses import dataclass
from typing import Any

import pytest

from transly_engine.pdf.fixtures import configure_test_fixtures
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import CapabilityUnavailable


@pytest.fixture(autouse=True)
def _reset_fixtures():
    configure_test_fixtures(None)
    yield
    configure_test_fixtures(None)


@dataclass
class FakeContext:
    stage: str
    payload: dict
    options: dict
    job_id: str = "job"
    input_refs: tuple = ()

    def __init__(self, stage: str, payload: dict):
        self.stage = stage
        self.payload = payload
        self.options = {}
        self.job_id = "job-1"
        self.input_refs = ()


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "capture",
        "stage": "render_pages",
        "input_subtype": "page",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _handler(context: Any) -> dict:
    return {"warnings": []}


def _module(name: str, routes: list[Route]) -> types.ModuleType:
    module = types.ModuleType(name)
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_builtin_registry_advertises_render_pages_route():
    registry = load_builtin_registry()
    route = registry.resolve(
        pipeline="capture",
        stage="render_pages",
        input_subtype="page",
        output_format="none",
    )
    assert route is not None
    assert route.handler.__name__ == "render_pages"


def test_duplicate_render_pages_route_is_rejected():
    module = _module("duplicate-pdf", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_stage_outside_pipeline_is_rejected():
    module = _module("bad-pipeline", [_route(pipeline="subtitle")])
    with pytest.raises(RegistryError, match="not in pipeline"):
        PipelineRegistry.from_modules([module])


def test_text_subtype_does_not_answer_for_render_pages():
    registry = load_builtin_registry()
    route = registry.resolve(
        pipeline="capture",
        stage="render_pages",
        input_subtype="text",
        output_format="none",
    )
    assert route is None


def test_missing_manifest_is_capability_unavailable(monkeypatch, tmp_path):
    from transly_engine.pipelines.dispatch import build_dispatcher as _build

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    dispatcher = _build()
    context = FakeContext("render_pages", {})
    # A PDF asset ref yields the `page` input subtype, so the route resolves to
    # the real `render_pages` handler; the failure below is the missing
    # workspace manifest, never an unresolved route.
    context.input_refs = ({"type": "asset", "asset_id": "asset-1"},)
    with pytest.raises(CapabilityUnavailable) as exc_info:
        dispatcher.dispatch(context)
    assert "manifest" in str(exc_info.value)


def test_malformed_manifest_is_capability_unavailable(monkeypatch, tmp_path):
    from transly_engine.pipelines.dispatch import build_dispatcher as _build

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    (tmp_path / "pdf-job-1.json").write_text("{ not json", encoding="utf-8")
    dispatcher = _build()
    context = FakeContext("render_pages", {})
    context.input_refs = ({"type": "asset", "asset_id": "asset-1"},)
    with pytest.raises(CapabilityUnavailable) as exc_info:
        dispatcher.dispatch(context)
    assert "manifest" in str(exc_info.value)


def test_missing_ocr_weight_names_the_component(monkeypatch, tmp_path):
    import json

    from transly_engine.pdf import MissingModelError
    from transly_engine.pipelines.registrations import pdf

    def missing_weight(*args, **kwargs):
        raise MissingModelError("rapidocr-ppocrv5-onnx")

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    source = tmp_path / "input.pdf"
    source.touch()
    (tmp_path / "pdf-job-1.json").write_text(
        json.dumps({"pdf_path": str(source)}), encoding="utf-8"
    )
    monkeypatch.setattr(pdf, "run_render_pages", missing_weight)
    with pytest.raises(CapabilityUnavailable) as raised:
        pdf.render_pages(FakeContext("render_pages", {}))
    assert raised.value.component == "rapidocr-ppocrv5-onnx"
