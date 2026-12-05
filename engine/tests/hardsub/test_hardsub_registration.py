"""Hardsub registration: region, sampling, OCR and merge routes only."""

from __future__ import annotations

import json
import types
from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.hardsub import fixtures
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable

FIXTURE_ROOT = Path(__file__).resolve().parents[3] / "tests" / "fixtures" / "hardsub"


@dataclass
class FakeContext:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict
    job_id: str = "test-job"
    cancel: object = None


def local_video_context(
    stage: str, *, media_path: str = "hardsub_local.mp4", job_id: str = "test-job"
) -> FakeContext:
    return FakeContext(
        stage=stage,
        payload={},
        input_refs=(
            {
                "type": "video",
                "url": "",
                "browser": "none",
                "profile_ref": "p",
                "media_path": media_path,
            },
        ),
        options={"output_format": "none"},
        job_id=job_id,
    )


def _write_region(workspace: Path, job_id: str, region: dict) -> None:
    (workspace / f"region-{job_id}.json").write_text(
        json.dumps(region), encoding="utf-8"
    )


def test_builtin_registry_advertises_delivered_hardsub_routes():
    registry = load_builtin_registry()
    for stage in ("detect_region", "sample_frames", "ocr_hardsub", "merge_cues"):
        route = registry.resolve(
            pipeline="video_link", stage=stage, input_subtype="video", output_format="none"
        )
        assert route is not None, stage
        assert route.handler.__name__ == stage


def test_unknown_subtype_does_not_answer_for_hardsub_stage():
    registry = load_builtin_registry()
    assert (
        registry.resolve(
            pipeline="video_link",
            stage="detect_region",
            input_subtype="audio",
            output_format="none",
        )
        is None
    )


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "video_link",
        "stage": "detect_region",
        "input_subtype": "video",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _handler(context):
    return {}


def _module(name, routes):
    module = types.ModuleType(name)
    module._handler = _handler
    module.ROUTES = tuple(routes)
    return module


def test_duplicate_hardsub_route_is_rejected():
    module = _module("dup-hardsub", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_full_hardsub_path_produces_pts_timed_cues(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    job = "hardsub-job"
    _write_region(tmp_path, job, {"x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95})

    dispatcher = build_dispatcher()
    assert dispatcher.dispatch(local_video_context("detect_region", job_id=job)) == {}
    assert dispatcher.dispatch(local_video_context("sample_frames", job_id=job)) == {}
    assert dispatcher.dispatch(local_video_context("ocr_hardsub", job_id=job)) == {}

    artifact = json.loads((tmp_path / f"ocr_hardsub-{job}.json").read_text(encoding="utf-8"))
    cues = artifact["cues"]
    assert [cue["text"] for cue in cues] == ["First subtitle line", "Second subtitle line"]
    assert cues[0]["source"] == "hardsub"
    assert cues[0]["start_ms"] == 500
    report = artifact["report"]
    assert report["ocr_count"] > 0
    assert "elapsed_seconds" in report


def test_invalid_region_is_the_closed_domain_failure(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    job = "bad-region"
    _write_region(tmp_path, job, {"x0": 1.2, "y0": 0.8, "x1": 1.5, "y1": 0.95})

    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(local_video_context("detect_region", job_id=job))
    assert exc.value.domain_code == "VL_HARDSUB_REGION_INVALID"
    assert exc.value.retryable is False


def test_missing_region_is_capability_unavailable(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(local_video_context("detect_region", job_id="no-region"))


def test_sample_frames_before_region_is_refused(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable, match="region"):
        dispatcher.dispatch(local_video_context("sample_frames", job_id="unconfirmed"))


def test_merge_cues_reads_both_artifacts(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    job = "merge-job"
    (tmp_path / f"ocr_hardsub-{job}.json").write_text(
        json.dumps({"cues": [{"text": "Hello world", "start_ms": 1000, "end_ms": 2000, "source": "hardsub"}]}),
        encoding="utf-8",
    )
    (tmp_path / f"transcribe-{job}.json").write_text(
        json.dumps({"cues": [{"text": "Hello world", "start_ms": 1200, "end_ms": 2200, "locator": "asr:v1:1200-2200"}]}),
        encoding="utf-8",
    )

    dispatcher = build_dispatcher()
    assert dispatcher.dispatch(local_video_context("merge_cues", job_id=job)) == {}

    artifact = json.loads((tmp_path / f"merge_cues-{job}.json").read_text(encoding="utf-8"))
    assert artifact["relation"] == "same"
    assert artifact["cues"][0]["source"] == "both"
