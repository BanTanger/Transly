"""Delivered video routes for the `video_link` pipeline (T19).

The frozen unit contract carries no video payload, so the link identity (URL and
browser) travels through the ``video`` input ref and the local-file media path
travels through the optional ``media_path`` payload field; every stage reads and
writes only its own piece of workspace state. The worker keeps ``MediaInfo`` and
the selected ``SubtitleChoice`` in this process's memory (they may hold signed
URLs) and never serializes them into IPC, options, checkpoints or error text.

The source order is ``text track -> graphic track -> hardsub -> audio`` and the
handlers stop at the first source that yields cues. Hardsub sampling/merge are
delegated to T35 and ASR to the ``audio`` registration; this module calls the
existing subtitle/ASR capabilities instead of writing a second subtitle or ASR
pipeline. The probe and downloads route through the fixture seam only under the
explicit ``--test-fixtures`` engine argument; everywhere else they use the lazy
real adapters (pinned yt-dlp, ffprobe, ffmpeg), whose live network path is
``NOT VERIFIED``. A missing yt-dlp/ffprobe/ffmpeg is a classified pause.
"""

from __future__ import annotations

import json
import os
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from transly_engine.ocr import DependencyError, MissingModelError
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable
from transly_engine.subtitle import parse_document
from transly_engine.video import adapters
from transly_engine.video.adapters import DependencyError as VideoDependencyError
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import MediaError, MediaInfo, SubtitleChoice, probe_local_file, resolve_link
from transly_engine.video.worker import (
    SUBTITLE_CANDIDATE_TIMEOUT_SECONDS,
    SUBTITLE_TOTAL_TIMEOUT_SECONDS,
    assert_language_wait as worker_assert_language_wait,
    cleanup as worker_cleanup,
    download_audio as worker_download_audio,
    download_subtitle as worker_download_subtitle,
    download_video as worker_download_video,
    extract_audio as worker_extract_audio,
    extract_bitmap_subtitle as worker_extract_bitmap_subtitle,
    language_wait_deadline as worker_language_wait_deadline,
    select_subtitle as worker_select_subtitle,
)

__all__ = [
    "ROUTES",
    "download_audio",
    "download_subtitle",
    "extract_audio",
    "extract_bitmap_subtitle",
    "ocr_bitmap_subtitle",
    "parse_subtitle",
    "probe_media",
    "select_subtitle",
    "transcribe",
    "vad",
]


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _workspace() -> Path:
    workspace = _env("TRANSLY_WORKSPACE")
    if not workspace:
        raise CapabilityUnavailable("video workspace is not granted by the runtime")
    path = Path(workspace)
    path.mkdir(parents=True, exist_ok=True)
    return path


def _adapters(
    report_progress: Callable[[int, int | None], None] | None = None,
    *,
    playback: bool = False,
    cancelled: Callable[[], bool] | None = None,
) -> Mapping[str, Any]:
    """The video media seam: the fixture stand-in under ``--test-fixtures``, the
    real lazy adapters everywhere else. The fixture seam is unreachable in a
    product engine because ``test_fixtures_dir`` returns ``None`` without the
    explicit ``--test-fixtures`` engine argument. ``report_progress`` reaches the
    downloader so a byte count becomes a ``job.progress`` event, never a log.
    """

    from transly_engine.video import fixtures

    root = fixtures.test_fixtures_dir()
    if root is not None:
        store = fixtures.FixtureMediaStore(root)
        return {
            "extractor": fixtures.fixture_extractor(store),
            "downloader": fixtures.fixture_downloader(store, report_progress),
            "prober": fixtures.fixture_prober(store),
            "ffmpeg": fixtures.fixture_ffmpeg(store),
            "space": lambda _dir: 10 * 1024 * 1024 * 1024,
        }
    return {
        "extractor": adapters.real_extractor(),
        "downloader": adapters.real_downloader(report_progress, playback=playback, cancelled=cancelled),
        "prober": adapters.real_prober(),
        "ffmpeg": adapters.real_ffmpeg(),
        "space": adapters.real_space(),
    }


@dataclass
class _Job:
    info: MediaInfo
    choice: SubtitleChoice | None = None
    candidates: tuple[SubtitleChoice, ...] = ()
    subtitle_path: Path | None = None
    audio_path: Path | None = None
    bitmap_frames: tuple[Path, ...] = ()
    video_path: Path | None = None
    video_mime: str | None = None
    video_width: int | None = None
    video_height: int | None = None
    language_wait_deadline: float | None = None
    media_dir: str = "media"


_JOBS: dict[str, _Job] = {}


def _job(context: Any) -> _Job:
    state = _JOBS.get(context.job_id)
    if state is None:
        raise CapabilityUnavailable("video probe has not run for this job")
    return state


def _video_ref(context: Any) -> Mapping[str, Any] | None:
    refs = getattr(context, "input_refs", ())
    first = refs[0] if refs else None
    if isinstance(first, Mapping) and first.get("type") == "video":
        return first
    return None


def _link_ref(context: Any) -> tuple[str, str]:
    ref = _video_ref(context)
    if ref is not None:
        url = ref.get("url")
        browser = ref.get("browser", "none")
        if isinstance(url, str) and url:
            return url, str(browser)
    raise CapabilityUnavailable("video link identity is not granted by the runtime")


def _media_path(context: Any) -> str:
    # A local-file input carries its granted path on the video ref; the ASR
    # audio reuse path carries it on the payload; a link has no granted path,
    # so it samples the picture ``probe_media`` already downloaded for playback.
    ref = _video_ref(context)
    if ref is not None:
        media_path = ref.get("media_path")
        if isinstance(media_path, str) and media_path:
            return media_path
    payload = getattr(context, "payload", None)
    if isinstance(payload, Mapping):
        media_path = payload.get("media_path")
        if isinstance(media_path, str) and media_path:
            return media_path
    state = _JOBS.get(context.job_id)
    if state is not None and state.video_path is not None and state.video_path.is_file():
        return str(state.video_path)
    raise CapabilityUnavailable("video media path is not granted by the runtime")


def _write_json(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _workspace()
    target = workspace / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(dict(payload), ensure_ascii=False, indent=2), encoding="utf-8"
    )


def _write_cues(context: Any, stage: str, cues: list[Mapping[str, Any]]) -> None:
    _write_json(context, stage, {"cues": cues})


def _playback_payload(job: _Job) -> Mapping[str, Any] | None:
    if job.video_path is None or not job.video_path.is_file():
        return None
    return {
        "kind": "link",
        "file": job.video_path.name,
        "mime_type": job.video_mime or "video/mp4",
        "width": job.video_width,
        "height": job.video_height,
        "duration_ms": job.info.duration_ms,
    }


def _capture_playback(
    context: Any, job: _Job, cancel: object | None, adapters: Mapping[str, Any]
) -> None:
    """Cache one link picture for the result player, best effort.

    A picture is playback only: a missing format, an over-budget size or a
    download failure leaves the subtitle result intact and reports
    ``{kind: unavailable}`` so the window can say why there is no video.
    """

    if job.info.kind != "link":
        _write_json(context, "probe_media", {"kind": "local"})
        return
    existing = _playback_payload(job)
    if existing is not None:
        _write_json(context, "probe_media", existing)
        return
    media = _workspace() / job.media_dir
    try:
        playback = worker_download_video(
            job.info,
            media / f"probe-{context.job_id}",
            cancel,
            adapters["downloader"],
            adapters["ffmpeg"],
            adapters["space"],
        )
        job.video_path = playback.path.replace(media / playback.path.name)
    except MediaError as error:
        _write_json(
            context,
            "probe_media",
            {"kind": "unavailable", "code": error.code.value},
        )
        return
    except (VideoDependencyError, OSError):
        _write_json(
            context,
            "probe_media",
            {"kind": "unavailable", "code": VideoLinkError.EXTRACTION_FAILED.value},
        )
        return
    job.video_mime = playback.mime_type
    job.video_width = playback.width
    job.video_height = playback.height
    if playback.audio_path is not None:
        job.audio_path = playback.audio_path
    elif job.info.has_audio_track:
        # A combined or generic direct-media picture carries its own audio.
        # ASR normalizes the container and extracts that track, so the Job
        # never downloads the same bytes a second time.
        job.audio_path = job.video_path
    payload = _playback_payload(job)
    if payload is not None:
        _write_json(context, "probe_media", payload)


# Transient classes the Job may auto-retry after the fixed backoff; every other
# closed VL_* code is deterministic (login, region, too-large, no-audio, ...).
_RETRYABLE_DOMAIN_CODES = frozenset(
    {
        VideoLinkError.RATE_LIMITED.value,
        VideoLinkError.TIMEOUT.value,
        VideoLinkError.NETWORK.value,
    }
)


def _failure(error: Exception) -> None:
    if isinstance(error, MediaError):
        raise CapabilityFailure(
            error.code.value,
            detail=error.detail,
            retryable=error.code.value in _RETRYABLE_DOMAIN_CODES,
        ) from error
    # A missing model/runtime names itself so the worker can auto-install it;
    # any other fault stays a bare not-ready.
    raise CapabilityUnavailable(str(error), component=component_of(error)) from error


def probe_media(context: Any) -> Mapping[str, Any]:
    """Resolve one link or probe one local container into in-memory media info."""

    cancel = getattr(context, "cancel", None)
    adapters = _adapters(
        getattr(context, "report_progress", None),
        playback=True,
        cancelled=getattr(cancel, "is_set", None),
    )
    try:
        ref = _video_ref(context)
        if ref is not None and isinstance(ref.get("media_path"), str) and ref["media_path"]:
            # A local-file video input: probe the container, never a link.
            info = probe_local_file(
                ref["media_path"], cancel, prober=adapters["prober"]
            )
        elif ref is not None:
            url, browser = _link_ref(context)
            info = resolve_link(
                url, browser, cancel,
                extractor=adapters["extractor"],
            )
        else:
            info = probe_local_file(
                _media_path(context), cancel, prober=adapters["prober"]
            )
    except (MediaError, VideoDependencyError) as error:
        _failure(error)
    job = _Job(info)
    # The host grants a private directory before probe. Standalone protocol
    # callers use the original media/ layout in their own workspace.
    directory = f"media-{context.job_id}"
    if (_workspace() / directory).is_dir():
        job.media_dir = directory
    _JOBS[context.job_id] = job
    _capture_playback(context, job, cancel, adapters)
    return {}


def select_subtitle(context: Any) -> Mapping[str, Any]:
    """Select one allowed subtitle track, or fall through to the next source."""

    job = _job(context)
    options = getattr(context, "options", None)
    source_language = options.get("source_lang") if isinstance(options, Mapping) else None
    if not source_language:
        source_language = "auto"
    selection = worker_select_subtitle(job.info, source_language)
    if selection.choice is None and selection.required_languages:
        # Hold a bounded source-language wait (design §字幕与语言 rule 2): the
        # runtime presents the languages and resolves them via
        # choose_source_language. The wait starts on first entry and expires at
        # LANGUAGE_WAIT_SECONDS, becoming VL_TIMEOUT, never a silent ASR fallback.
        now = time.monotonic()
        if job.language_wait_deadline is None:
            job.language_wait_deadline = worker_language_wait_deadline(now)
        try:
            worker_assert_language_wait(job.language_wait_deadline, now)
        except MediaError as error:
            _failure(error)
        raise CapabilityUnavailable(
            "source language is required: " + ",".join(selection.required_languages)
        )
    if selection.choice is None:
        return {}
    job.choice = selection.choice
    job.candidates = selection.candidates
    return {}


def _no_source(context: Any) -> Mapping[str, Any]:
    report = getattr(context, "report_progress", None)
    if report is not None:
        report(0, 0)
    return {}


def download_subtitle(context: Any) -> Mapping[str, Any]:
    """Download the selected subtitle track into the workspace.

    A probe with no selected subtitle track falls through to the next source
    (graphic/audio); it never fabricates a download or fails the Job.
    """

    job = _job(context)
    if job.choice is None:
        return _no_source(context)
    cancel = getattr(context, "cancel", None)
    adapters = _adapters(getattr(context, "report_progress", None))
    work_dir = _workspace() / job.media_dir
    try:
        job.subtitle_path = worker_download_subtitle(
            job.choice, work_dir, cancel, adapters["downloader"]
        )
    except (MediaError, VideoDependencyError) as error:
        _failure(error)
    return {}


# Download failures that are access restrictions, never "no subtitle": they
# stop immediately instead of falling through to the next candidate or ASR.
_STOP_CODES = frozenset(
    {
        VideoLinkError.LOGIN_REQUIRED.value,
        VideoLinkError.REGION_RESTRICTED.value,
        VideoLinkError.RATE_LIMITED.value,
        VideoLinkError.TIMEOUT.value,
        VideoLinkError.NETWORK.value,
    }
)


def _parse_cues(path: Path, language: str | None) -> list[Mapping[str, Any]]:
    """Parse one downloaded subtitle file into ordered cues.

    Raises ``OSError``/``ValueError`` for unreadable, invalid or cue-less input;
    the caller advances to the next candidate on those.
    """

    text = path.read_text(encoding="utf-8")
    document = parse_document(text, source_language=language)
    return [
        {
            "text": cue.text,
            "start_ms": cue.start_ms,
            "end_ms": cue.end_ms,
            "locator": f"subtitle:v1:{document.format}:{cue.ordinal}:{cue.start_ms}-{cue.end_ms}",
        }
        for cue in document.cues
    ]


def parse_subtitle(context: Any) -> Mapping[str, Any]:
    """Parse the downloaded subtitle into ordered cues.

    A candidate with no cue (an empty VTT, an invalid time field, an unsupported
    format) advances to the next candidate in the fixed order; when every
    candidate is empty the stage falls through to the next source (ASR). An
    access restriction (login/region/rate/timeout/network) stops immediately.
    """

    job = _job(context)
    cancel = getattr(context, "cancel", None)
    adapters = _adapters(getattr(context, "report_progress", None))
    work_dir = _workspace() / job.media_dir

    candidates = list(job.candidates) or ([job.choice] if job.choice is not None else [])
    if not candidates and job.subtitle_path is None:
        return _no_source(context)
    start = 0
    started = time.monotonic()
    if job.subtitle_path is not None:
        try:
            cues = _parse_cues(job.subtitle_path, job.choice.language if job.choice else None)
        except (OSError, ValueError):
            cues = []
        if cues:
            _write_cues(context, "parse_subtitle", cues)
            return {}
        start = 1

    for candidate in candidates[start:]:
        if time.monotonic() - started > SUBTITLE_TOTAL_TIMEOUT_SECONDS:
            _failure(MediaError(VideoLinkError.TIMEOUT, detail="subtitle fetch timed out"))
        candidate_started = time.monotonic()
        try:
            path = worker_download_subtitle(
                candidate, work_dir, cancel, adapters["downloader"]
            )
        except MediaError as error:
            if error.code.value in _STOP_CODES:
                _failure(error)
            continue
        except VideoDependencyError as error:
            _failure(error)
        job.choice = candidate
        job.subtitle_path = path
        try:
            cues = _parse_cues(path, candidate.language)
        except (OSError, ValueError):
            cues = []
        if time.monotonic() - candidate_started > SUBTITLE_CANDIDATE_TIMEOUT_SECONDS:
            _failure(MediaError(VideoLinkError.TIMEOUT, detail="subtitle candidate timed out"))
        if cues:
            _write_cues(context, "parse_subtitle", cues)
            return {}
    # Every candidate was empty: fall through to the next source.
    return {}


def extract_bitmap_subtitle(context: Any) -> Mapping[str, Any]:
    """Extract a bitmap subtitle track's frames (local files only).

    The absence of a bitmap track is a fall-through to the next source, never a
    failure: a link or a text-track container simply has no graphic track.
    """

    job = _job(context)
    tracks = job.info.bitmap_subtitle_tracks
    if not tracks:
        job.bitmap_frames = ()
        return _no_source(context)
    cancel = getattr(context, "cancel", None)
    adapters = _adapters(getattr(context, "report_progress", None))
    work_dir = _workspace() / job.media_dir
    try:
        job.bitmap_frames = worker_extract_bitmap_subtitle(
            _media_path(context), tracks[0], work_dir, adapters["ffmpeg"]
        )
    except (MediaError, VideoDependencyError) as error:
        _failure(error)
    return {}


def ocr_bitmap_subtitle(context: Any) -> Mapping[str, Any]:
    """OCR the extracted bitmap frames via the OCR capability, or fall through.

    A graphic-track video with no OCR capability (no granted model root) is
    classified as unsupported and falls through to ASR; it never fabricates a
    cue. With a granted model, each frame is recognized and its text becomes an
    ordered cue.
    """

    job = _job(context)
    frames = job.bitmap_frames
    if not frames:
        return _no_source(context)
    try:
        cues = _ocr_bitmap_frames(frames)
    except (MissingModelError, DependencyError):
        # The OCR image route is not ready in this engine; the graphic branch is
        # unsupported and the caller continues to the next source (ASR).
        return {}
    if not cues:
        return {}
    _write_cues(context, "ocr_bitmap_subtitle", cues)
    return {}


def _ocr_bitmap_frames(frames: tuple[Path, ...]) -> list[Mapping[str, Any]]:
    """Recognize each bitmap frame and fold the text into ordered cues."""

    from transly_engine.ocr import resolve_model_assets, run_ocr

    root = _env("TRANSLY_MODEL_ASSETS")
    model_assets = resolve_model_assets(Path(root) if root else Path("."))
    cues: list[Mapping[str, Any]] = []
    for ordinal, frame in enumerate(frames):
        result = run_ocr(frame, model_assets=model_assets)
        text = " ".join(block.source_text for block in result.blocks).strip()
        if not text:
            continue
        cues.append(
            {
                "text": text,
                "start_ms": ordinal * 1000,
                "end_ms": (ordinal + 1) * 1000,
                "locator": f"subtitle:v1:bitmap:{ordinal}:{ordinal * 1000}-{(ordinal + 1) * 1000}",
            }
        )
    return cues


def download_audio(context: Any) -> Mapping[str, Any]:
    """Download the best pure-audio format, guarded by the fixed budgets."""

    job = _job(context)
    cancel = getattr(context, "cancel", None)
    adapters = _adapters(getattr(context, "report_progress", None))
    work_dir = _workspace() / job.media_dir
    if job.audio_path is not None and job.audio_path.is_file():
        # The playback mux already downloaded this Job's audio; reusing it avoids
        # a second network pass for the ASR branch.
        return {}
    try:
        job.audio_path = worker_download_audio(
            job.info, work_dir, cancel, adapters["downloader"], adapters["space"]
        )
    except (MediaError, VideoDependencyError) as error:
        _failure(error)
    return {}


def extract_audio(context: Any) -> Mapping[str, Any]:
    """Extract a local container's audio into a WAV."""

    job = _job(context)
    adapters = _adapters(getattr(context, "report_progress", None))
    work_dir = _workspace() / job.media_dir
    try:
        job.audio_path = worker_extract_audio(
            _media_path(context), work_dir, adapters["ffmpeg"]
        )
    except (MediaError, VideoDependencyError) as error:
        _failure(error)
    return {}


def _audio_context(context: Any) -> Any:
    """Build the ASR payload from the job's downloaded/extracted audio path."""

    from dataclasses import replace

    job = _job(context)
    if job.audio_path is None:
        raise CapabilityUnavailable("no audio was downloaded or extracted for this job")
    # The platform metadata wins when it names the spoken language; otherwise
    # the language the user chose for this Job decides. `und`/`auto` mean the
    # caller has no preference, and SenseVoice's language ID takes over.
    requested = None
    payload = getattr(context, "payload", None)
    if isinstance(payload, Mapping):
        candidate = payload.get("source_lang")
        if isinstance(candidate, str) and candidate not in {"", "und", "auto"}:
            requested = candidate
    source_lang = job.info.language or requested or "auto"
    return replace(
        context,
        payload={
            "media_path": str(job.audio_path),
            "source_lang": source_lang,
            "resume_from_ms": 0,
        },
    )


def vad(context: Any) -> Mapping[str, Any]:
    """Delegate VAD to the ASR capability for the video pipeline."""

    from transly_engine.pipelines.registrations import asr

    return asr.vad(_audio_context(context))


def transcribe(context: Any) -> Mapping[str, Any]:
    """Delegate transcription to the ASR capability for the video pipeline."""

    from transly_engine.pipelines.registrations import asr

    return asr.transcribe(_audio_context(context))


def cleanup(context: Any) -> Mapping[str, Any]:
    """Remove the job's temporary media, stage artifacts and in-memory worker.

    Every artifact is removed before a success terminal outcome; a leftover
    directory or stage file surfaces ``VL_CLEANUP_FAILED`` instead of reporting
    success while temporary media remains.
    """

    from transly_engine.pipelines.registrations import hardsub

    hardsub.release(context.job_id)
    job = _JOBS.pop(context.job_id, None)
    workspace = _workspace()
    if job is not None:
        try:
            worker_cleanup(workspace / job.media_dir)
        except MediaError as error:
            _failure(error)
    for artifact in workspace.glob(f"*-{context.job_id}.json"):
        try:
            artifact.unlink()
        except OSError as error:
            raise CapabilityFailure(
                VideoLinkError.CLEANUP_FAILED.value,
                detail="stage artifact could not be removed",
            ) from error
    return {}


ROUTES = (
    Route(
        pipeline="video_link",
        stage="probe_media",
        input_subtype="video",
        output_format="none",
        handler=probe_media,
    ),
    Route(
        pipeline="video_link",
        stage="select_subtitle",
        input_subtype="video",
        output_format="none",
        handler=select_subtitle,
    ),
    Route(
        pipeline="video_link",
        stage="download_subtitle",
        input_subtype="video",
        output_format="none",
        handler=download_subtitle,
    ),
    Route(
        pipeline="video_link",
        stage="parse_subtitle",
        input_subtype="video",
        output_format="none",
        handler=parse_subtitle,
    ),
    Route(
        pipeline="video_link",
        stage="extract_bitmap_subtitle",
        input_subtype="video",
        output_format="none",
        handler=extract_bitmap_subtitle,
    ),
    Route(
        pipeline="video_link",
        stage="ocr_bitmap_subtitle",
        input_subtype="video",
        output_format="none",
        handler=ocr_bitmap_subtitle,
    ),
    Route(
        pipeline="video_link",
        stage="download_audio",
        input_subtype="video",
        output_format="none",
        handler=download_audio,
    ),
    Route(
        pipeline="video_link",
        stage="extract_audio",
        input_subtype="video",
        output_format="none",
        handler=extract_audio,
    ),
    Route(
        pipeline="video_link",
        stage="vad",
        input_subtype="audio",
        output_format="none",
        handler=vad,
    ),
    Route(
        pipeline="video_link",
        stage="transcribe",
        input_subtype="audio",
        output_format="none",
        handler=transcribe,
    ),
    Route(
        pipeline="video_link",
        stage="cleanup",
        input_subtype="video",
        output_format="none",
        handler=cleanup,
    ),
)
