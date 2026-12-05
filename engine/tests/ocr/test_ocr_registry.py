"""OCR registration: only the `capture` page routes, no fabricated capability."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.ocr.fixtures import configure_test_fixtures
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import CapabilityUnavailable

FIXTURE_ROOT = Path(__file__).resolve().parents[3] / "tests" / "fixtures" / "visual"


@pytest.fixture(autouse=True)
def _reset_fixtures():
    configure_test_fixtures(None)
    yield
    configure_test_fixtures(None)


@dataclass
class FakeContext:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict


def page_context(stage: str) -> FakeContext:
    return FakeContext(
        stage=stage,
        payload={},
        input_refs=({"type": "asset", "asset_id": "00000000-0000-7000-8000-000000000000"},),
        options={"output_format": "none"},
    )


def test_builtin_registry_advertises_delivered_ocr_routes():
    registry = load_builtin_registry()
    detect = registry.resolve(
        pipeline="capture", stage="detect_text", input_subtype="page", output_format="none"
    )
    assert detect is not None
    assert detect.handler.__name__ == "detect_text"
    ocr = registry.resolve(
        pipeline="capture", stage="ocr", input_subtype="page", output_format="none"
    )
    assert ocr is not None
    assert ocr.handler.__name__ == "ocr"


def test_text_subtype_does_not_answer_for_ocr_stage():
    registry = load_builtin_registry()
    assert (
        registry.resolve(
            pipeline="capture", stage="ocr", input_subtype="text", output_format="none"
        )
        is None
    )


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "capture",
        "stage": "ocr",
        "input_subtype": "page",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _handler(context):
    return {}


def _module(name, routes):
    import types

    module = types.ModuleType(name)
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_duplicate_ocr_route_is_rejected():
    module = _module("duplicate-ocr", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_unknown_ocr_input_subtype_is_rejected():
    module = _module("bad-subtype", [_route(input_subtype="bubble")])
    with pytest.raises(RegistryError, match="unknown input subtype"):
        PipelineRegistry.from_modules([module])


def test_dispatcher_routes_ocr_stage_through_the_real_handler(monkeypatch):
    monkeypatch.setenv("TRANSLY_OCR_IMAGE", str(FIXTURE_ROOT / "manga-page-01.png"))
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(Path(".")))
    configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    output = dispatcher.dispatch(page_context("detect_text"))
    assert output == {}


def test_dispatcher_missing_model_is_capability_unavailable_not_success(monkeypatch):
    monkeypatch.setenv("TRANSLY_OCR_IMAGE", str(FIXTURE_ROOT / "manga-page-01.png"))
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("ocr"))


def test_fixture_env_var_alone_does_not_enable_the_seam(monkeypatch):
    monkeypatch.setenv("TRANSLY_OCR_IMAGE", str(FIXTURE_ROOT / "manga-page-01.png"))
    monkeypatch.setenv(
        "TRANSLY_OCR_FIXTURE", str(FIXTURE_ROOT / "manga-page-01.detector.json")
    )
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    # The inherited environment variable is ignored: without --test-fixtures the
    # real adapter runs and pauses on the missing weight.
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("ocr"))


def test_dispatcher_ungranted_image_is_capability_unavailable(monkeypatch):
    monkeypatch.delenv("TRANSLY_OCR_IMAGE", raising=False)
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("detect_text"))
