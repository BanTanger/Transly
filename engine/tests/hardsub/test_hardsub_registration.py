"""Hardsub registration: region, sampling, OCR and merge routes only."""

from __future__ import annotations

import json
import types
from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.hardsub import fixtures
from transly_engine.pipelines.registrations.hardsub import suggest_candidates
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


def test_sub_minimum_region_is_rejected_with_frame_size(monkeypatch, tmp_path):
    # A 0.0001x0.0001 region passes the structural checks alone; once the probe
    # carries the 1280x720 frame size it collapses to 0x0 pixels and is rejected
    # by the 64x24 minimum.
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    from transly_engine.video import fixtures as video_fixtures

    video_fixtures.configure_test_fixtures(FIXTURE_ROOT)
    job = "tiny-region"
    _write_region(tmp_path, job, {"x0": 0.0, "y0": 0.0, "x1": 0.0001, "y1": 0.0001})

    dispatcher = build_dispatcher()
    dispatcher.dispatch(local_video_context("probe_media", job_id=job))
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(local_video_context("detect_region", job_id=job))
    assert exc.value.domain_code == "VL_HARDSUB_REGION_INVALID"


def test_all_empty_frames_is_region_invalid(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    job = "empty-job"
    _write_region(tmp_path, job, {"x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95})

    dispatcher = build_dispatcher()
    assert dispatcher.dispatch(local_video_context("detect_region", job_id=job)) == {}
    assert (
        dispatcher.dispatch(
            local_video_context("sample_frames", job_id=job, media_path="hardsub_empty.mp4")
        )
        == {}
    )
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(
            local_video_context("ocr_hardsub", job_id=job, media_path="hardsub_empty.mp4")
        )
    assert exc.value.domain_code == "VL_HARDSUB_REGION_INVALID"


def test_missing_ocr_weights_is_model_unavailable(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    job = "no-weights"
    _write_region(tmp_path, job, {"x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95})

    dispatcher = build_dispatcher()
    assert dispatcher.dispatch(local_video_context("detect_region", job_id=job)) == {}
    assert (
        dispatcher.dispatch(
            local_video_context(
                "sample_frames", job_id=job, media_path="hardsub_unrecognized.mp4"
            )
        )
        == {}
    )
    with pytest.raises(CapabilityUnavailable) as exc:
        dispatcher.dispatch(
            local_video_context(
                "ocr_hardsub", job_id=job, media_path="hardsub_unrecognized.mp4"
            )
        )
    assert exc.value.component == "rapidocr-ppocrv5-onnx"


@pytest.mark.parametrize("grant_root", [False, True])
def test_missing_subtitle_model_names_the_install(monkeypatch, tmp_path, grant_root):
    from transly_engine.pipelines.registrations import hardsub

    if grant_root:
        monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    else:
        monkeypatch.delenv("TRANSLY_MODEL_ASSETS", raising=False)
    with pytest.raises(CapabilityUnavailable) as exc:
        hardsub._real_sample_frames("video.mp4", None, hardsub.Region(0, 0, 1, 1))
    assert exc.value.component == "rapidocr-ppocrv5-onnx"


def test_two_bit_caption_change_is_read_once_per_line(monkeypatch, tmp_path):
    from dataclasses import replace
    from transly_engine.pipelines.registrations import hardsub

    fifth = 0x632800008C53000095930000834F000060300000000000
    sixth = 0x632800008C5300009D970000834F000060300000000000
    hashes = iter([fifth, fifth, sixth, sixth])
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    monkeypatch.setattr(hardsub, "difference_hash", lambda rows: next(hashes))
    monkeypatch.setattr(hardsub, "probe_local_file", lambda *a, **kw: types.SimpleNamespace(width=64, height=24))

    def stream(args, *, frame_size):
        for value in (10, 10, 20, 20):
            yield bytes([value]) * frame_size

    class Reader:
        def __init__(self, assets):
            pass

        def read(self, image, region, frame):
            text = "FIFTH CAPTION" if image.getpixel((0, 0)) == 10 else "SIXTH CAPTION"
            return replace(frame, text=text)

    monkeypatch.setattr(hardsub, "stream_video_frames", stream)
    monkeypatch.setattr(hardsub, "SubtitleReader", Reader)
    frames, count = hardsub._real_sample_frames("video.mp4", None, hardsub.Region(0, 0, 1, 1))
    assert count == 2
    assert [(frame.pts_ms, frame.text) for frame in frames] == [
        (0, "FIFTH CAPTION"), (500, "FIFTH CAPTION"),
        (1000, "SIXTH CAPTION"), (1500, "SIXTH CAPTION"),
    ]


def test_suggest_candidates_require_explicit_confirmation(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    job = "suggest-job"

    # Requested: candidates come back from the delivered sampling/OCR data, and
    # nothing is auto-enabled (no region manifest is written by the request).
    candidates = suggest_candidates(local_video_context("suggest_region", job_id=job))
    assert candidates
    assert candidates[0]["coverage"] > 0.0
    assert not (tmp_path / f"region-{job}.json").is_file()

    # Deny: without a confirmed manifest the picture branch refuses.
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(local_video_context("detect_region", job_id=job))

    # Confirm: writing one candidate enables it, and detect_region accepts it.
    chosen = candidates[0]
    _write_region(
        tmp_path,
        job,
        {"x0": chosen["x0"], "y0": chosen["y0"], "x1": chosen["x1"], "y1": chosen["y1"]},
    )
    assert dispatcher.dispatch(local_video_context("detect_region", job_id=job)) == {}


def test_suggest_candidates_without_delivered_data_is_unavailable(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(None)
    with pytest.raises(CapabilityUnavailable):
        suggest_candidates(local_video_context("suggest_region", job_id="no-data"))


def test_link_uses_downloaded_picture_and_merges_deduped_pts(monkeypatch, tmp_path):
    import shutil
    import subprocess
    from dataclasses import replace

    from transly_engine.pipelines.registrations import hardsub, video
    from transly_engine.video import fixtures as video_fixtures
    from transly_engine.video.resolve import MediaInfo

    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg or not shutil.which("ffprobe"):
        pytest.skip("requires the desktop ffmpeg and ffprobe tools")
    fixtures.configure_test_fixtures(None)
    video_fixtures.configure_test_fixtures(None)
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))
    path = tmp_path / "playback.mkv"
    subprocess.run([
        ffmpeg, "-v", "error", "-f", "lavfi", "-i", "color=black:s=320x200:r=10:d=4",
        "-vf", "drawbox=x=40:y=150:w=80:h=32:color=white:t=fill:enable='lt(t,2)',"
        "drawbox=x=180:y=150:w=80:h=32:color=white:t=fill:enable='gte(t,2)'",
        "-c:v", "ffv1", str(path),
    ], check=True)
    reads = []

    class Reader:
        def __init__(self, assets):
            pass

        def read(self, image, region, frame):
            assert image.size == (320, 52)
            reads.append(frame.pts_ms)
            text = "First line" if image.getpixel((70, 20)) > 128 else "Second line"
            return replace(frame, text=text, box=(0.2, 0.8, 0.8, 0.95))

    monkeypatch.setattr(hardsub, "SubtitleReader", Reader)
    job_id = "downloaded"
    info = MediaInfo("link", "example", 4000, None, (), (), (), ())
    monkeypatch.setitem(video._JOBS, job_id, video._Job(info, video_path=path))
    context = local_video_context("detect_region", job_id=job_id)
    context.input_refs[0].update(url="https://fixture.test/clip", media_path=None)
    dispatcher = build_dispatcher()
    for stage in ("detect_region", "sample_frames", "ocr_hardsub"):
        dispatcher.dispatch(replace(context, stage=stage))
    assert reads == [0, 2000]
    assert not (tmp_path / f"region-{job_id}.json").exists()
    (tmp_path / f"transcribe-{job_id}.json").write_text(json.dumps({"cues": [
        {"text": "First line", "start_ms": 100, "end_ms": 1900},
    ]}))
    dispatcher.dispatch(replace(context, stage="merge_cues"))
    merged = json.loads((tmp_path / f"merge_cues-{job_id}.json").read_text())
    assert [(c["source"], c["text"], c["start_ms"], c["end_ms"]) for c in merged["cues"]] == [
        ("both", "First line", 100, 1900), ("hardsub", "Second line", 2000, 4000),
    ]


@pytest.mark.parametrize("texts", [["Logo"] * 4, ["A", "B", "A", "B"], ["A", "", "A", "B", "B"]])
def test_link_rejects_static_or_unstable_text(monkeypatch, tmp_path, texts):
    from dataclasses import replace
    from transly_engine.pipelines.registrations import video
    from transly_engine.video.resolve import MediaInfo

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    (tmp_path / "media").mkdir()
    path = tmp_path / "media" / "clip.mp4"
    path.with_suffix(".hardsub.json").write_text(json.dumps({"frames": [
        {"text": text, "pts_ms": index * 500, "dhash": 15 << (index * 4),
         "box": [0.2, 0.8, 0.8, 0.95]}
        for index, text in enumerate(texts)
    ]}))
    fixtures.configure_test_fixtures(tmp_path)
    job_id = "static"
    info = MediaInfo("link", "example", 4000, None, (), (), (), ())
    monkeypatch.setitem(video._JOBS, job_id, video._Job(info, video_path=path))
    context = local_video_context("detect_region", job_id=job_id)
    context.input_refs[0].update(url="https://fixture.test/clip", media_path=None)
    dispatcher = build_dispatcher()
    try:
        dispatcher.dispatch(context)
        dispatcher.dispatch(replace(context, stage="sample_frames"))
        with pytest.raises(CapabilityFailure) as exc:
            dispatcher.dispatch(replace(context, stage="ocr_hardsub"))
        assert exc.value.domain_code == "VL_HARDSUB_REGION_INVALID"
    finally:
        fixtures.configure_test_fixtures(None)
