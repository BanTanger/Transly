"""Video registration: only the `video_link` routes, no fabricated success."""

from __future__ import annotations

import json
import types
from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable
from transly_engine.video import adapters, fixtures

FIXTURE_ROOT = Path(__file__).resolve().parents[4] / "tests" / "fixtures" / "video"


@dataclass
class FakeContext:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict
    job_id: str = "test-job"
    cancel: object = None


def video_context(
    stage: str,
    *,
    url: str = "https://fixture.test/single_manual",
    job_id: str = "test-job",
    options: dict | None = None,
) -> FakeContext:
    return FakeContext(
        stage=stage,
        payload={},
        input_refs=({"type": "video", "url": url, "browser": "none", "profile_ref": "p", "media_path": None},),
        options=options if options is not None else {"output_format": "none"},
        job_id=job_id,
    )


def local_video_context(stage: str, *, media_path: str = "local.mp4", job_id: str = "test-job") -> FakeContext:
    return FakeContext(
        stage=stage,
        payload={},
        input_refs=({"type": "video", "url": "", "browser": "none", "profile_ref": "p", "media_path": media_path},),
        options={"output_format": "none"},
        job_id=job_id,
    )


def test_builtin_registry_advertises_delivered_video_routes():
    registry = load_builtin_registry()
    for stage in (
        "probe_media", "select_subtitle", "download_subtitle", "parse_subtitle",
        "extract_bitmap_subtitle", "ocr_bitmap_subtitle", "download_audio",
        "extract_audio", "cleanup",
    ):
        route = registry.resolve(
            pipeline="video_link", stage=stage, input_subtype="video", output_format="none"
        )
        assert route is not None, stage
        assert route.handler.__name__ == stage


def test_text_subtype_does_not_answer_for_video_stage():
    registry = load_builtin_registry()
    assert registry.resolve(
        pipeline="video_link", stage="probe_media", input_subtype="text", output_format="none"
    ) is None


def _route(**overrides) -> Route:
    fields = {
        "pipeline": "video_link",
        "stage": "probe_media",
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
    module.__name__ = name
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_duplicate_video_route_is_rejected():
    module = _module("duplicate-video", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_unknown_video_input_subtype_is_rejected():
    module = _module("bad-video-subtype", [_route(input_subtype="bubble")])
    with pytest.raises(RegistryError, match="unknown input subtype"):
        PipelineRegistry.from_modules([module])


def test_dispatcher_routes_probe_through_real_handler(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    output = dispatcher.dispatch(video_context("probe_media", job_id="probe-1"))
    assert output == {}


def test_dispatcher_manual_subtitle_path_produces_cues(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "subtitle-path"
    assert dispatcher.dispatch(video_context("probe_media", job_id=job)) == {}
    assert dispatcher.dispatch(video_context("select_subtitle", job_id=job)) == {}
    assert dispatcher.dispatch(video_context("download_subtitle", job_id=job)) == {}
    assert dispatcher.dispatch(video_context("parse_subtitle", job_id=job)) == {}

    artifact = tmp_path / f"parse_subtitle-{job}.json"
    cues = json.loads(artifact.read_text(encoding="utf-8"))["cues"]
    assert cues[0]["text"] == "Hello world"
    assert cues[1]["text"] == "Second line"


def test_dispatcher_explicit_source_lang_selects_that_language(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "explicit-lang"
    url = "https://fixture.test/multi_lang"
    opts = {"output_format": "none", "source_lang": "zh-Hans"}
    assert dispatcher.dispatch(video_context("probe_media", url=url, job_id=job, options=opts)) == {}
    assert dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job, options=opts)) == {}
    assert dispatcher.dispatch(video_context("download_subtitle", url=url, job_id=job, options=opts)) == {}
    assert dispatcher.dispatch(video_context("parse_subtitle", url=url, job_id=job, options=opts)) == {}

    artifact = tmp_path / f"parse_subtitle-{job}.json"
    cues = json.loads(artifact.read_text(encoding="utf-8"))["cues"]
    assert cues[0]["text"] == "中文第一句"


def test_dispatcher_auto_multi_language_requires_choice(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "auto-multi"
    url = "https://fixture.test/multi_lang"
    assert dispatcher.dispatch(video_context("probe_media", url=url, job_id=job)) == {}
    # Auto mode with two manual tracks and no reliable original language asks
    # for an explicit choice instead of picking one arbitrarily.
    with pytest.raises(CapabilityUnavailable) as exc:
        dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job))
    assert "source language is required" in str(exc.value)


def test_dispatcher_source_language_wait_expires_into_timeout(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "auto-multi-timeout"
    url = "https://fixture.test/multi_lang"
    assert dispatcher.dispatch(video_context("probe_media", url=url, job_id=job)) == {}
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job))

    # Once the 10-minute bound expires without a choice, the wait is a classified
    # VL_TIMEOUT, never an indefinite ENGINE_NOT_READY loop.
    from transly_engine.pipelines.registrations import video as video_mod

    video_mod._JOBS[job].language_wait_deadline = 0.0
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job))
    assert exc.value.domain_code == "VL_TIMEOUT"


def test_dispatcher_empty_vtt_retries_next_candidate(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "candidate-retry"
    url = "https://fixture.test/candidate_fallback"
    assert dispatcher.dispatch(video_context("probe_media", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("download_subtitle", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("parse_subtitle", url=url, job_id=job)) == {}

    artifact = tmp_path / f"parse_subtitle-{job}.json"
    cues = json.loads(artifact.read_text(encoding="utf-8"))["cues"]
    # The empty VTT yields no cue, so the next candidate (the SRT) is tried.
    assert cues[0]["text"] == "Fallback cue"


def test_dispatcher_empty_vtt_without_fallback_falls_through_to_audio(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "empty-vtt"
    url = "https://fixture.test/empty_vtt"
    assert dispatcher.dispatch(video_context("probe_media", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("select_subtitle", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("download_subtitle", url=url, job_id=job)) == {}
    # The only candidate is empty: parse falls through instead of failing, and
    # the audio fallback is still available.
    assert dispatcher.dispatch(video_context("parse_subtitle", url=url, job_id=job)) == {}
    assert dispatcher.dispatch(video_context("download_audio", url=url, job_id=job)) == {}


def test_dispatcher_no_subtitle_falls_back_to_audio_download(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "no-subtitle"
    dispatcher.dispatch(video_context("probe_media", url="https://fixture.test/no_subtitle", job_id=job))
    assert dispatcher.dispatch(video_context("select_subtitle", job_id=job)) == {}
    for stage in ("download_subtitle", "parse_subtitle", "extract_bitmap_subtitle", "ocr_bitmap_subtitle"):
        progress = []
        context = video_context(stage, job_id=job)
        context.report_progress = lambda completed, total: progress.append((completed, total))
        assert dispatcher.dispatch(context) == {}
        assert progress == [(0, 0)]
    # The audio fallback downloads audio instead of producing no audio.
    assert dispatcher.dispatch(video_context("download_audio", job_id=job)) == {}


def test_dispatcher_local_file_routes_to_video_link(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "local-file"
    # A local media path on the video ref must resolve to the video_link
    # pipeline (not the audio pipeline), and select its local text track.
    assert dispatcher.dispatch(local_video_context("probe_media", job_id=job)) == {}
    assert dispatcher.dispatch(local_video_context("select_subtitle", job_id=job)) == {}


def test_dispatcher_no_bitmap_track_falls_through(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "no-bitmap"
    dispatcher.dispatch(video_context("probe_media", url="https://fixture.test/single_manual", job_id=job))
    # A link has no bitmap track: the graphic branch falls through, not fail.
    assert dispatcher.dispatch(video_context("extract_bitmap_subtitle", job_id=job)) == {}


def test_dispatcher_graphic_only_falls_through_to_asr(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    job = "graphic-only"
    assert dispatcher.dispatch(local_video_context("probe_media", media_path="graphic_only.mp4", job_id=job)) == {}
    assert dispatcher.dispatch(local_video_context("extract_bitmap_subtitle", media_path="graphic_only.mp4", job_id=job)) == {}
    # No granted OCR model: the graphic branch is unsupported and falls through
    # to ASR instead of fabricating a cue.
    assert dispatcher.dispatch(local_video_context("ocr_bitmap_subtitle", media_path="graphic_only.mp4", job_id=job)) == {}


def test_dispatcher_playlist_is_classified_failure(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(
            video_context("probe_media", url="https://fixture.test/playlist", job_id="playlist")
        )
    assert exc.value.domain_code == "VL_NOT_SINGLE_MEDIA"
    assert exc.value.retryable is False


def test_dispatcher_region_lock_is_classified_region_restricted(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(FIXTURE_ROOT)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityFailure) as exc:
        dispatcher.dispatch(
            video_context("probe_media", url="https://fixture.test/region_restricted", job_id="region")
        )
    assert exc.value.domain_code == "VL_REGION_RESTRICTED"
    assert exc.value.retryable is False


def test_dispatcher_product_engine_missing_ffprobe_pauses(monkeypatch, tmp_path):
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    fixtures.configure_test_fixtures(None)
    # A product engine without ffprobe classifies a local probe as a pause
    # (DependencyError), never a fabricated media or a crash.
    monkeypatch.setattr(adapters, "_which", lambda _name: None)
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(local_video_context("probe_media", job_id="no-ffprobe"))


def test_link_playback_reuses_the_picture_for_asr(monkeypatch, tmp_path):
    from transly_engine.pipelines.registrations import video as video_mod
    from transly_engine.video.resolve import AudioFormat, MediaInfo, VideoFormat

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    url = "https://cdn.test/remote_control.php?file=a.mp4&acctoken=x"
    info = MediaInfo(
        kind="link",
        title="t",
        duration_ms=1000,
        language=None,
        subtitles=(),
        automatic_captions=(),
        bitmap_subtitle_tracks=(),
        audio_formats=(AudioFormat(url=url),),
        video_formats=(
            VideoFormat(url=url, acodec="unknown", vcodec="", ext="mp4", filesize=4096),
        ),
    )
    job = video_mod._Job(info)
    from transly_engine.video.worker import reset_rate_limit

    reset_rate_limit()

    downloads = []

    def downloader(download_url, work_dir, headers, filesize):
        downloads.append((download_url, filesize))
        work_dir.mkdir(parents=True, exist_ok=True)
        target = work_dir / "remote_control.php"
        target.write_bytes(b"media")
        return target

    def ffmpeg(args, work_dir):
        Path(args[-1]).write_bytes(b"muxed")
        return 0

    class Context:
        job_id = "playback-reuse"

    video_mod._capture_playback(
        Context(),
        job,
        None,
        {"downloader": downloader, "ffmpeg": ffmpeg, "space": lambda _dir: 10**12},
    )

    # One download, one mux; the ASR stage reads that picture instead of
    # fetching the same bytes as a separate audio track.
    assert downloads == [(url, 4096)]
    assert job.video_path is not None and job.video_path.is_file()
    assert job.audio_path == job.video_path
    payload = json.loads((tmp_path / "probe_media-playback-reuse.json").read_text())
    assert payload["kind"] == "link"
    video_mod._JOBS.pop("playback-reuse", None)
    reset_rate_limit()


def test_audio_context_prefers_platform_language_then_the_job_choice():
    from transly_engine.pipelines.registrations import video as video_mod
    from transly_engine.video.resolve import MediaInfo

    def media(language: str | None) -> MediaInfo:
        return MediaInfo(
            kind="link",
            title="t",
            duration_ms=1000,
            language=language,
            subtitles=(),
            automatic_captions=(),
            bitmap_subtitle_tracks=(),
            audio_formats=(),
        )

    def context(source_lang: str) -> FakeContext:
        return FakeContext(
            stage="vad",
            payload={"source_lang": source_lang},
            input_refs=(),
            options={"output_format": "none"},
            job_id="audio-lang",
        )

    job = "audio-lang"
    # Platform metadata wins when it names the spoken language.
    video_mod._JOBS[job] = video_mod._Job(info=media("zh-Hans"), audio_path=Path("/tmp/a.wav"))
    assert video_mod._audio_context(context("ja")).payload["source_lang"] == "zh-Hans"

    # Without metadata the language the user chose for this Job decides.
    video_mod._JOBS[job] = video_mod._Job(info=media(None), audio_path=Path("/tmp/a.wav"))
    assert video_mod._audio_context(context("ja")).payload["source_lang"] == "ja"

    # `und` means no preference; the detected language takes over.
    assert video_mod._audio_context(context("und")).payload["source_lang"] == "auto"
    video_mod._JOBS.pop(job)
