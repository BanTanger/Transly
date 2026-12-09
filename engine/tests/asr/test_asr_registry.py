"""ASR registration: only the `audio` vad/transcribe routes, no fabricated cues."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.asr.fixtures import configure_test_fixtures
from transly_engine.pipelines.registry import PipelineRegistry, RegistryError, Route, load_builtin_registry
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.protocol.errors import CapabilityUnavailable

FIXTURE_ROOT = Path(__file__).resolve().parent / "fixtures"
ZH = str(FIXTURE_ROOT / "zh.wav")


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


def asr_context(stage: str, *, media_path: str | None = None, source_lang: str = "zh", resume_from_ms: int = 0) -> FakeContext:
    payload = (
        {"media_path": media_path, "source_lang": source_lang, "resume_from_ms": resume_from_ms}
        if media_path is not None
        else {}
    )
    return FakeContext(
        stage=stage,
        payload=payload,
        input_refs=({"type": "asset", "asset_id": "00000000-0000-7000-8000-000000000000"},),
        options={"output_format": "none"},
    )


def test_builtin_registry_advertises_delivered_asr_routes():
    registry = load_builtin_registry()
    vad = registry.resolve(
        pipeline="audio", stage="vad", input_subtype="audio", output_format="none"
    )
    assert vad is not None
    assert vad.handler.__name__ == "vad"
    transcribe = registry.resolve(
        pipeline="audio", stage="transcribe", input_subtype="audio", output_format="none"
    )
    assert transcribe is not None
    assert transcribe.handler.__name__ == "transcribe"


def test_text_subtype_does_not_answer_for_asr_stage():
    registry = load_builtin_registry()
    assert (
        registry.resolve(
            pipeline="audio", stage="transcribe", input_subtype="text", output_format="none"
        )
        is None
    )


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "audio",
        "stage": "transcribe",
        "input_subtype": "audio",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _handler(context):
    return {"cues": []}


def _module(name, routes):
    import types

    module = types.ModuleType(name)
    module.__name__ = name
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_duplicate_asr_route_is_rejected():
    module = _module("duplicate-asr", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_unknown_asr_input_subtype_is_rejected():
    module = _module("bad-subtype", [_route(input_subtype="bubble")])
    with pytest.raises(RegistryError, match="unknown input subtype"):
        PipelineRegistry.from_modules([module])


def test_dispatcher_routes_transcribe_through_the_real_handler(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    output = dispatcher.dispatch(asr_context("transcribe", media_path=ZH, source_lang="zh"))
    assert output == {
        "cues": [
            {
                "text": "你好，世界",
                "start_ms": 500,
                "end_ms": 1500,
                "locator": "asr:v1:500-1500",
                "adapter": "sensevoice",
            },
            {
                "text": "这是第二句",
                "start_ms": 1800,
                "end_ms": 2800,
                "locator": "asr:v1:1800-2800",
                "adapter": "sensevoice",
            },
        ]
    }


def test_dispatcher_routes_silence_to_zero_cues(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    silence = str(FIXTURE_ROOT / "silence.wav")
    output = dispatcher.dispatch(asr_context("transcribe", media_path=silence, source_lang="zh"))
    assert output == {"cues": []}


def test_dispatcher_missing_model_is_capability_unavailable_not_success(monkeypatch):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(asr_context("transcribe", media_path=ZH, source_lang="zh"))


def test_dispatcher_ungranted_media_is_capability_unavailable(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(asr_context("transcribe"))


def test_fixture_env_var_alone_does_not_enable_the_seam(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_ASR_FIXTURE", str(FIXTURE_ROOT))
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(asr_context("transcribe", media_path=ZH, source_lang="zh"))


def _raiser(error: Exception):
    def _fail(*args, **kwargs):
        raise error

    return _fail


def test_missing_media_binary_names_the_absent_component(monkeypatch, tmp_path):
    # A bundle without ffprobe/ffmpeg is a deterministic packaging defect: the
    # pause must name the binary so the UI offers the install, never the bare
    # not-ready that invites a retry nothing can satisfy (issue #70).
    from transly_engine.asr.errors import DependencyError
    from transly_engine.pipelines.registrations import asr as registration

    fail = _raiser(DependencyError("ffprobe"))
    monkeypatch.setattr(registration, "run_vad_stage", fail)
    monkeypatch.setattr(registration, "run_transcribe_stage", fail)
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    for handler, stage in ((registration.vad, "vad"), (registration.transcribe, "transcribe")):
        with pytest.raises(CapabilityUnavailable) as raised:
            handler(asr_context(stage, media_path=ZH, source_lang="zh"))
        assert raised.value.component == "ffprobe"
        assert isinstance(raised.value.__cause__, DependencyError)


def test_missing_weight_names_the_model_id_and_keeps_the_chain(monkeypatch, tmp_path):
    from transly_engine.asr.errors import MissingModelError
    from transly_engine.pipelines.registrations import asr as registration

    fail = _raiser(MissingModelError("silero-vad-onnx"))
    monkeypatch.setattr(registration, "run_vad_stage", fail)
    monkeypatch.setattr(registration, "run_transcribe_stage", fail)
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    for handler, stage in ((registration.vad, "vad"), (registration.transcribe, "transcribe")):
        with pytest.raises(CapabilityUnavailable) as raised:
            handler(asr_context(stage, media_path=ZH, source_lang="zh"))
        assert raised.value.component == "silero-vad-onnx"
        assert isinstance(raised.value.__cause__, MissingModelError)
