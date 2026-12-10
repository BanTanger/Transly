"""OCR registration: only the `capture` page routes, no fabricated capability."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.ocr.errors import InvalidGeometryError, UnsupportedImageError
from transly_engine.ocr.fixtures import configure_test_fixtures
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import (
    CapabilityFailure,
    CapabilityUnavailable,
    DispatchContractError,
)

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
    job_id: str = "test-job"


def page_context(stage: str, *, image_path: str | None = None) -> FakeContext:
    payload = {"image_path": image_path} if image_path is not None else {}
    return FakeContext(
        stage=stage,
        payload=payload,
        input_refs=({"type": "asset", "asset_id": "00000000-0000-7000-8000-000000000000"},),
        options={"output_format": "none"},
    )


PAGE = str(FIXTURE_ROOT / "manga-page-01.png")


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
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(Path(".")))
    configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    output = dispatcher.dispatch(page_context("detect_text", image_path=PAGE))
    assert output == {"warnings": []}


def test_dispatcher_missing_model_is_capability_unavailable_not_success(monkeypatch):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("ocr", image_path=PAGE))


def test_fixture_env_var_alone_does_not_enable_the_seam(monkeypatch):
    monkeypatch.setenv(
        "TRANSLY_OCR_FIXTURE", str(FIXTURE_ROOT / "manga-page-01.detector.json")
    )
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    # The inherited environment variable is ignored: without --test-fixtures the
    # real adapter runs and pauses on the missing weight.
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("ocr", image_path=PAGE))


def test_dispatcher_ungranted_image_is_capability_unavailable(monkeypatch):
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    # No image_path in the stage payload is a classified failure, never a guess.
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(page_context("detect_text"))


def test_empty_recognition_reaches_the_stage_result_as_a_warning(monkeypatch, tmp_path):
    import json

    from transly_engine.pipelines.registrations.ocr import ocr as ocr_handler

    fixture = tmp_path / "manga-page-01.detector.json"
    fixture.write_text(
        json.dumps(
            {
                "page": {"width": 1125, "height": 1635},
                "reading_direction": "rtl",
                "source_lang": "ja",
                "regions": [
                    {
                        "polygon": [[100, 100], [200, 100], [200, 300], [100, 300]],
                        "confidence": 1.0,
                        "panel": 0,
                        "bubble": 0,
                        "line": 0,
                        "text": "",
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(Path(".")))
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    configure_test_fixtures(tmp_path)
    output = ocr_handler(page_context("ocr", image_path=PAGE))
    assert any(warning["code"] == "OCR_LOW_CONFIDENCE" for warning in output["warnings"])


def test_invalid_detector_geometry_is_a_classified_contract_failure(monkeypatch):
    # A mask region outside the unit square must reach the worker as the
    # deliberate "output violates the frozen contract" failure, not as an
    # unnamed exception from the geometry module.
    from transly_engine.pipelines.registrations import ocr as registration

    def _broken_detect(*args, **kwargs):
        raise InvalidGeometryError("coordinate 1.4 is outside [0, 1]")

    monkeypatch.setattr(registration, "run_detect_text", _broken_detect)
    monkeypatch.setattr(registration, "run_ocr", _broken_detect)
    configure_test_fixtures(FIXTURE_ROOT)
    for handler in (registration.detect_text, registration.ocr):
        with pytest.raises(DispatchContractError):
            handler(page_context("ocr", image_path=PAGE))


def test_missing_model_names_the_absent_weight(monkeypatch):
    # A missing weight pauses the Job and names the model, so the UI can point
    # at the absent asset instead of a bare not-ready.
    from transly_engine.ocr.errors import MissingModelError
    from transly_engine.pipelines.registrations import ocr as registration

    def _missing_weight(*args, **kwargs):
        raise MissingModelError("comic-text-detector-onnx")

    monkeypatch.setattr(registration, "run_detect_text", _missing_weight)
    configure_test_fixtures(FIXTURE_ROOT)
    with pytest.raises(CapabilityUnavailable) as raised:
        registration.detect_text(page_context("detect_text", image_path=PAGE))
    assert raised.value.component == "comic-text-detector-onnx"


def test_missing_inference_runtime_is_capability_unavailable_with_component(monkeypatch):
    # A missing onnxruntime is a packaging defect: it must reach the worker as a
    # classified pause naming the component, never the bare DependencyError the
    # worker turns into an unclassified ENGINE_CRASHED (issue #77).
    from transly_engine.ocr.errors import DependencyError
    from transly_engine.pipelines.registrations import ocr as registration

    def _missing_runtime(*args, **kwargs):
        raise DependencyError("onnxruntime")

    monkeypatch.setattr(registration, "run_detect_text", _missing_runtime)
    monkeypatch.setattr(registration, "run_ocr", _missing_runtime)
    configure_test_fixtures(FIXTURE_ROOT)
    for handler in (registration.detect_text, registration.ocr):
        with pytest.raises(CapabilityUnavailable) as raised:
            handler(page_context("ocr", image_path=PAGE))
        assert raised.value.component == "onnxruntime"


def test_an_undecodable_page_is_a_classified_input_rejection(monkeypatch):
    """UnsupportedImageError must never reach the worker as ENGINE_CRASHED (#120)."""

    def refuse(*_args, **_kwargs):
        raise UnsupportedImageError("page cannot be decoded")

    monkeypatch.setattr("transly_engine.pipelines.registrations.ocr.run_detect_text", refuse)
    monkeypatch.setattr("transly_engine.pipelines.registrations.ocr.run_ocr", refuse)
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(Path(".")))
    dispatcher = build_dispatcher()
    for stage in ("detect_text", "ocr"):
        with pytest.raises(CapabilityFailure) as raised:
            dispatcher.dispatch(page_context(stage, image_path=PAGE))
        assert raised.value.domain_code == "IMG_UNSUPPORTED_FORMAT"
        assert raised.value.retryable is False
