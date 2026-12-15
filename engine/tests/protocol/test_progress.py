"""Byte/page progress crosses the engine protocol as throttled ``job.progress`` events."""

from __future__ import annotations

import io
import json
import shutil
import time
from pathlib import Path
from typing import Any

import pytest

from support import DIGEST, Harness, hello_frame, id7, options, run_frame, shutdown_frame, translate_unit
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registrations import video
from transly_engine.video import adapters
from transly_engine.video.resolve import MediaInfo, VideoFormat


class ProgressDispatcher:
    """Reports progress around the unit result, like a real downloading stage."""

    def __init__(self) -> None:
        self.contexts: list[Any] = []

    def dispatch(self, context: Any) -> dict[str, Any]:
        self.contexts.append(context)
        context.report_progress(1, 4)
        time.sleep(0.12)
        context.report_progress(2, 4)
        time.sleep(0.12)
        context.report_progress(4, 4)
        return {"segments": [{"segment_id": id7(11), "text": "translated"}]}

    def close(self) -> None:
        return None


def test_dispatch_progress_becomes_job_progress_event_frames() -> None:
    dispatcher = ProgressDispatcher()
    harness = Harness(dispatcher).start()
    try:
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        harness.send(run_frame(generation=3, job_generation=7, job_id=id7(31)))

        events = []
        while True:
            frame = harness.read(2.0)
            if frame["kind"] == "event":
                events.append(frame)
                continue
            assert frame["kind"] == "response"
            break

        assert [(event["payload"]["completed"], event["payload"]["total"]) for event in events] == [
            (1, 4),
            (2, 4),
            (4, 4),
        ]
        assert all(event["type"] == "job.progress" for event in events)
        assert all(event["job_id"] == id7(31) and event["generation"] == 7 for event in events)
        assert [event["source_seq"] for event in events] == sorted(
            event["source_seq"] for event in events
        )
        assert len({event["source_seq"] for event in events}) == len(events)

        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_unknown_total_is_a_null_event_field_not_a_fabricated_percent() -> None:
    class UnknownTotal(ProgressDispatcher):
        def dispatch(self, context: Any) -> dict[str, Any]:
            context.report_progress(0, None)
            context.report_progress(1024, None)
            context.report_progress(4096, None)
            return {"segments": [{"segment_id": id7(11), "text": "translated"}]}

    harness = Harness(UnknownTotal()).start()
    try:
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        harness.send(run_frame(generation=3, job_generation=7, job_id=id7(31)))
        assert harness.read(2.0)["payload"] == {"stage": "translate", "completed": 0, "total": None}
        event = harness.read(2.0)
        assert event["kind"] == "event"
        assert event["payload"] == {"stage": "translate", "completed": 4096, "total": None}
        assert set(event) == {
            "v", "kind", "engine_generation", "job_id", "generation", "source_seq", "type", "payload",
        }
        assert harness.read(2.0)["kind"] == "response"
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


@pytest.mark.parametrize("content_length", [True, False], ids=["known", "unknown"])
def test_probe_media_reports_playback_bytes_without_leaking_link_data(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, content_length: bool
) -> None:
    body = b"playback bytes"
    total = len(body) if content_length else None
    response = io.BytesIO(body)
    response.headers = {"Content-Length": str(total)} if content_length else {}
    picture = VideoFormat(
        url="https://cdn.test/private.mp4?token=signed-secret",
        http_headers=(("Cookie", "session=cookie-secret"),),
        vcodec="h264", acodec="aac", ext="mp4",
    )
    info = MediaInfo(
        kind="link", title="clip", duration_ms=1000, language=None,
        subtitles=(), automatic_captions=(), bitmap_subtitle_tracks=(),
        audio_formats=(), video_formats=(picture,),
    )

    def mux(args, work_dir):
        shutil.copyfile(args[args.index("-i") + 1], args[-1])
        return 0

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    monkeypatch.setattr(video, "_JOBS", {})
    monkeypatch.setattr(adapters, "real_extractor", lambda: lambda url, browser: info)
    monkeypatch.setattr(adapters, "real_ffmpeg", lambda: mux)
    monkeypatch.setattr(adapters, "real_space", lambda: lambda path: 10**12)
    monkeypatch.setattr(adapters, "assert_public_target", lambda host: None)
    monkeypatch.setattr("urllib.request.urlopen", lambda request, timeout: response)

    job_id = id7(127)
    request = run_frame(
        job_id=job_id,
        input_refs=[{
            "type": "video", "url": "https://fixture.test/private-link",
            "browser": "none", "profile_ref": "fixture", "media_path": None,
        }],
        options_value=options(output_format="none"),
        unit={
            "stage": "probe_media", "payload": {}, "unit_key": DIGEST,
            "input_fingerprint": DIGEST, "execution_fingerprint": DIGEST,
        },
    )
    harness = Harness(build_dispatcher()).start()
    try:
        harness.send(hello_frame())
        assert harness.read()["result"] == {"state": "ready"}
        harness.send(request)
        for completed in (0, len(body)):
            event = harness.read()
            assert event["kind"] == "event" and event["type"] == "job.progress"
            assert event["job_id"] == job_id
            assert event["payload"] == {"stage": "probe_media", "completed": completed, "total": total}
        assert harness.read()["result"]["result"] == {}
        playback = json.loads((tmp_path / f"probe_media-{job_id}.json").read_text())
        assert playback["kind"] == "link"
        assert (tmp_path / "media" / playback["file"]).read_bytes() == body
        for private in ("private-link", "private.mp4", "signed-secret", "cookie-secret", tmp_path.name):
            assert private.encode() not in harness.raw_stdout
            assert private not in harness.stderr.getvalue()
    finally:
        harness.close()
