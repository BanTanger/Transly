"""ASR registration: only the `audio` vad/transcribe routes, no fabricated cues."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.asr.fixtures import configure_test_fixtures
from transly_engine.pipelines.registry import PipelineRegistry, RegistryError, Route, load_builtin_registry
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable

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


def test_dispatcher_missing_model_is_capability_failure_with_rt_code(monkeypatch):
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", "/nonexistent-models")
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityFailure) as raised:
        dispatcher.dispatch(asr_context("transcribe", media_path=ZH, source_lang="zh"))
    assert raised.value.domain_code.startswith("RT_MISSING_")
    assert raised.value.retryable is True
    assert raised.value.detail


def test_dispatcher_missing_ffmpeg_is_capability_failure_not_model_pause(monkeypatch, tmp_path):
    from transly_engine.asr import errors as asr_errors
    import transly_engine.pipelines.registrations.asr as asr_reg

    def boom(*_args, **_kwargs):
        raise asr_errors.DependencyError("ffprobe")

    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    monkeypatch.setattr(asr_reg, "run_vad_stage", boom)
    configure_test_fixtures(None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityFailure) as raised:
        dispatcher.dispatch(asr_context("vad", media_path=ZH, source_lang="zh"))
    assert raised.value.domain_code == "RT_MISSING_FFPROBE"
    assert raised.value.detail == "ffprobe"
    assert raised.value.retryable is False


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
    # Missing weights are now a classified CapabilityFailure (RT_*), not a bare
    # CapabilityUnavailable — still never a fabricated success.
    with pytest.raises(CapabilityFailure) as raised:
        dispatcher.dispatch(asr_context("transcribe", media_path=ZH, source_lang="zh"))
    assert raised.value.domain_code.startswith("RT_MISSING_")
