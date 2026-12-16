"""Image registration: only the `capture` page routes, no fabricated capability."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

from transly_engine.image.fixtures import configure_test_fixtures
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
    job_id: str
    input_refs: tuple = ()
    options: dict = None

    def __post_init__(self):
        if self.options is None:
            self.options = {}


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "capture",
        "stage": "repair_image",
        "input_subtype": "page",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _handler(context: Any) -> dict:
    return {}


def _module(name: str, routes: list[Route]) -> ModuleType:
    module = ModuleType(name)
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_builtin_registry_advertises_image_routes():
    registry = load_builtin_registry()
    repair = registry.resolve(
        pipeline="capture", stage="repair_image", input_subtype="page", output_format="none"
    )
    assert repair is not None
    assert repair.handler.__name__ == "repair_image"
    typeset = registry.resolve(
        pipeline="capture", stage="typeset", input_subtype="page", output_format="none"
    )
    assert typeset is not None
    assert typeset.handler.__name__ == "typeset"
    for output_format in ("png", "webp", "pdf"):
        route = registry.resolve(
            pipeline="capture",
            stage="export",
            input_subtype="page",
            output_format=output_format,
        )
        assert route is not None, f"export {output_format} route missing"


def test_duplicate_image_route_is_rejected():
    module = _module("duplicate-image", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_unknown_image_output_format_is_rejected():
    module = _module("bad-format", [_route(stage="export", output_format="jpeg")])
    with pytest.raises(RegistryError, match="unknown output format"):
        PipelineRegistry.from_modules([module])


def test_stage_outside_pipeline_is_rejected():
    module = _module("bad-pipeline", [_route(pipeline="speech")])
    with pytest.raises(RegistryError, match="stage"):
        PipelineRegistry.from_modules([module])


def test_text_subtype_does_not_answer_for_repair_image():
    registry = load_builtin_registry()
    route = registry.resolve(
        pipeline="capture", stage="repair_image", input_subtype="text", output_format="none"
    )
    assert route is None


def test_missing_manifest_is_capability_unavailable(monkeypatch, tmp_path):
    from transly_engine.pipelines.dispatch import build_dispatcher

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(
            FakeContext("repair_image", {}, job_id="missing-job")
        )


def test_textured_repair_requests_hosted_lama(monkeypatch, tmp_path):
    from transly_engine.image.fixtures import synthesize_page
    from transly_engine.pipelines.registrations import image

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path / "empty"))
    page = synthesize_page("textured", tmp_path)
    monkeypatch.setattr(image, "_resolve_page", lambda context: page)
    with pytest.raises(CapabilityUnavailable) as raised:
        image.repair_image(FakeContext("repair_image", {}, job_id="job-1"))
    assert raised.value.component == "lama-onnx"


def test_missing_inpainting_runtime_names_the_component(monkeypatch, tmp_path):
    from transly_engine.image import DependencyError
    from transly_engine.pipelines.registrations import image

    def missing_runtime(*args, **kwargs):
        raise DependencyError("onnxruntime")

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    monkeypatch.setattr(image, "_resolve_page", lambda context: None)
    monkeypatch.setattr(image, "run_repair_image", missing_runtime)
    with pytest.raises(CapabilityUnavailable) as raised:
        image.repair_image(FakeContext("repair_image", {}, job_id="job-1"))
    assert raised.value.component == "onnxruntime"
