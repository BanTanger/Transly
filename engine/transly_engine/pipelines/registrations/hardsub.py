"""Delivered hardsub routes for the `video_link` pipeline (T35).

The picture branch adds four stages after the T19 probe: ``detect_region``
validates the user-confirmed region (an invalid region is the closed
``VL_HARDSUB_REGION_INVALID``), ``sample_frames`` samples frames by PTS with a
32x8 difference-hash skip, ``ocr_hardsub`` recognizes each kept frame and folds
the results into PTS-timed cues, and ``merge_cues`` merges the picture cues with
the ASR cues from the ``transcribe`` artifact. The optional polish is a pure
function, not a route. The region travels through a workspace manifest written by
the product seam (the ``video_set_hardsub_region`` command) or, in the developer
driver, directly by the scenario; frames stay in memory and never touch disk.
"""

from __future__ import annotations

import json
import os
import time
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from transly_engine.hardsub import (
    MergeCue,
    Region,
    SampledFrame,
    assemble_cues,
    dedupe_frames,
    merge_cues as merge_cues_fn,
    suggest_regions,
    validate_region,
)
from transly_engine.hardsub import fixtures as hardsub_fixtures
from transly_engine.ocr import MissingModelError
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable
from transly_engine.video.cookies.errors import VideoLinkError

# Reuse the T19 video registration for the probe identity, the granted media
# path and the fixture seam. Both modules own adjacent stages of the same
# `video_link` pipeline and share one in-process media state.
from transly_engine.pipelines.registrations import video as _video

__all__ = [
    "ROUTES",
    "detect_region",
    "merge_cues",
    "ocr_hardsub",
    "sample_frames",
    "suggest_candidates",
]

_REGION_FILE = "region-{job_id}.json"


def _env(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


def _workspace() -> Path:
    workspace = _env("TRANSLY_WORKSPACE")
    if not workspace:
        raise CapabilityUnavailable("hardsub workspace is not granted by the runtime")
    path = Path(workspace)
    path.mkdir(parents=True, exist_ok=True)
    return path


@dataclass
class _Job:
    region: Region | None = None
    frames: tuple[SampledFrame, ...] = ()
    sampled: bool = False


_JOBS: dict[str, _Job] = {}


def _job(context: Any) -> _Job:
    state = _JOBS.get(context.job_id)
    if state is None:
        state = _Job()
        _JOBS[context.job_id] = state
    return state


def _read_region(workspace: Path, job_id: str) -> Region | None:
    path = workspace / _REGION_FILE.format(job_id=job_id)
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise CapabilityUnavailable(f"hardsub region manifest is unreadable: {error}") from error
    if not isinstance(data, dict):
        raise CapabilityUnavailable("hardsub region manifest must be an object")
    try:
        return Region(
            x0=float(data["x0"]),
            y0=float(data["y0"]),
            x1=float(data["x1"]),
            y1=float(data["y1"]),
        )
    except (KeyError, TypeError, ValueError) as error:
        raise CapabilityUnavailable("hardsub region manifest lacks x0/y0/x1/y1") from error


def _write_artifact(context: Any, stage: str, payload: Mapping[str, Any]) -> None:
    workspace = _workspace()
    target = workspace / f"{stage}-{context.job_id}.json"
    target.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
    )


def _read_cues(stage: str, job_id: str) -> list[Mapping[str, Any]]:
    workspace = _workspace()
    path = workspace / f"{stage}-{job_id}.json"
    if not path.is_file():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise CapabilityUnavailable(f"{stage} artifact is unreadable: {error}") from error
    cues = data.get("cues") if isinstance(data, dict) else None
    return list(cues) if isinstance(cues, list) else []


def _region_invalid(detail: str) -> None:
    raise CapabilityFailure(
        VideoLinkError.HARDSUB_REGION_INVALID.value,
        detail=detail,
        retryable=False,
    )


def _frame_size(context: Any) -> tuple[int | None, int | None]:
    """The probed video frame dimensions, or ``None`` before the probe.

    The 64x24 pixel-minimum check only runs when the frame size is known
    (``validate_region``). The product path probes first, so the check is
    enforced there; the unit tests that skip the probe still get the structural
    checks only.
    """

    try:
        info = _video._job(context).info
    except CapabilityUnavailable:
        return None, None
    return info.width, info.height


def detect_region(context: Any) -> Mapping[str, Any]:
    """Validate the user-confirmed region, or fail with the closed code.

    The region travels through the ``region-<job>.json`` workspace manifest
    written by the runtime after the user confirms a box. An invalid or missing
    region stops the branch instead of fabricating an empty cue. When the frame
    size was probed, a region smaller than 64x24 pixels is also rejected.
    """

    workspace = _workspace()
    region = _read_region(workspace, context.job_id)
    if region is None:
        raise CapabilityUnavailable("hardsub region is not granted by the runtime")
    frame_width, frame_height = _frame_size(context)
    reasons = validate_region(region, frame_width=frame_width, frame_height=frame_height)
    if reasons:
        _region_invalid("; ".join(reasons))
    _job(context).region = region
    _write_artifact(
        context,
        "detect_region",
        {"region": {"x0": region.x0, "y0": region.y0, "x1": region.x1, "y1": region.y1}},
    )
    return {}


def sample_frames(context: Any) -> Mapping[str, Any]:
    """Sample frames by PTS (2 fps, 32x8 difference-hash skip), in memory only.

    The media must have been probed by ``probe_media`` first. Under the fixture
    seam the frames and their hashes are read from the fixture sidecar; the real
    ffmpeg adapter is ``NOT VERIFIED``. The kept frames stay in this process's
    memory and are never written to disk.
    """

    job = _job(context)
    if job.region is None:
        raise CapabilityUnavailable("hardsub region has not been confirmed")
    cancel = getattr(context, "cancel", None)
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        from transly_engine.protocol.errors import JobCancelled

        raise JobCancelled()

    media_path = _video._media_path(context)
    stem = Path(media_path).stem
    store = hardsub_fixtures.test_fixtures_dir()
    if store is None:
        # Real adapter: ffmpeg sample + 32x8 hash. Requires the packaged ffmpeg;
        # NOT VERIFIED in this worktree.
        frames = _real_sample_frames(media_path, context)
    else:
        frames = dedupe_frames(hardsub_fixtures.HardsubFixtureStore(store).frames(stem))
    job.frames = tuple(frames)
    job.sampled = True
    _write_artifact(
        context,
        "sample_frames",
        {"sampled": len(frames), "pts": [frame.pts_ms for frame in frames]},
    )
    return {}


def _real_sample_frames(media_path: str, context: Any) -> list[SampledFrame]:
    """Real ffmpeg sampling. Not exercised without packaged ffmpeg and frames."""

    del media_path, context
    raise CapabilityUnavailable(
        "real frame sampling requires the packaged ffmpeg; use --test-fixtures"
    )


def ocr_hardsub(context: Any) -> Mapping[str, Any]:
    """Recognize each kept frame and fold the results into PTS-timed cues.

    A corrupt or unrecognizable frame is skipped and counted, never dropping the
    whole run. Missing OCR weights are a classified ``CapabilityUnavailable``
    (``MODEL_UNAVAILABLE``) pause, never an empty success. The report records the
    OCR count and elapsed time (acceptance requires it, never claims frame-level
    precision).
    """

    job = _job(context)
    if not job.sampled:
        raise CapabilityUnavailable("hardsub frames have not been sampled")
    started = time.monotonic()
    frames = job.frames

    recognized: list[SampledFrame] = []
    skipped = 0
    for frame in frames:
        text = frame.text
        confidence = frame.confidence
        if text is None:
            # Real adapter: recognize the in-memory frame. NOT VERIFIED.
            try:
                from transly_engine.hardsub.ocr import recognize_subtitle_image

                recognition = recognize_subtitle_image(
                    b"", model_assets=None, fixture_dir=None
                )
                text, confidence = recognition.text, recognition.confidence
            except MissingModelError as error:
                # No granted OCR weights is a classified MODEL_UNAVAILABLE pause
                # (docs/design/22-hardsub-ocr.md §7), never an empty success: a
                # silent `{}` here would let the worker ingest zero segments and
                # finish the Job "succeeded". The ASR fallback is only for "all
                # three sources produced no valid cue", which missing weights is
                # not.
                raise CapabilityUnavailable(str(error)) from error
        if not text:
            skipped += 1
            continue
        recognized.append(
            SampledFrame(pts_ms=frame.pts_ms, dhash=frame.dhash, text=text, confidence=confidence)
        )

    cues, warnings = assemble_cues(recognized)
    if not cues:
        # The region has no stable subtitle text (all frames empty, or only
        # half-subtitles dropped by the two-frame rule): the closed-domain
        # failure, never an empty success.
        _region_invalid("the region produced no stable subtitle text")
    _write_artifact(
        context,
        "ocr_hardsub",
        {
            "cues": [cue.to_dict() for cue in cues],
            "report": _report(started, len(recognized), skipped),
            "warnings": warnings,
        },
    )
    return {}


def _report(started: float, ocr_count: int, skipped: int) -> dict[str, object]:
    return {
        "ocr_count": ocr_count,
        "skipped": skipped,
        "elapsed_seconds": round(time.monotonic() - started, 3),
        "fps": 2,
    }


def merge_cues(context: Any) -> Mapping[str, Any]:
    """Merge the picture cues with the ASR cues; the model is never called.

    The picture side is the ``ocr_hardsub`` artifact (falling back to the T19
    ``ocr_bitmap_subtitle`` artifact); the speech side is the ``transcribe``
    artifact. The merged cues keep ``source`` and, for different sentences, two
    lines.
    """

    picture = _read_cues("ocr_hardsub", context.job_id) or _read_cues(
        "ocr_bitmap_subtitle", context.job_id
    )
    speech = _read_cues("transcribe", context.job_id)

    picture_cues = [MergeCue.from_mapping(entry) for entry in picture]
    speech_cues = [
        MergeCue.from_mapping({**entry, "source": "asr"}) for entry in speech
    ]
    result = merge_cues_fn(picture_cues, speech_cues)
    _write_artifact(
        context,
        "merge_cues",
        {
            "cues": [cue.to_dict() for cue in result.cues],
            "relation": result.relation,
            "offset_ms": result.offset_ms,
            "coverage": (
                {
                    "covered_ratio": result.coverage.covered_ratio,
                    "extra_ratio": result.coverage.extra_ratio,
                }
                if result.coverage is not None
                else None
            ),
            "warnings": list(result.warnings),
        },
    )
    return {}


def suggest_candidates(context: Any) -> list[dict[str, object]]:
    """Build candidate regions on explicit request, without enabling one.

    This is the optional auto-suggest (docs/design/22-hardsub-ocr.md §2), not a
    pipeline stage: the automatic flow never calls it, and it never writes the
    confirmed-region manifest. It clusters the delivered sampled/OCR data and
    returns candidates for the user to confirm; without that data (the real
    detector is unavailable) it is a classified ``CapabilityUnavailable``.
    """

    store = hardsub_fixtures.test_fixtures_dir()
    if store is None:
        raise CapabilityUnavailable(
            "region suggestion requires the delivered sampled/OCR data"
        )
    media_path = _video._media_path(context)
    stem = Path(media_path).stem
    frames = hardsub_fixtures.HardsubFixtureStore(store).frames(stem)
    return [candidate.to_dict() for candidate in suggest_regions(frames)]


ROUTES = (
    Route(
        pipeline="video_link",
        stage="detect_region",
        input_subtype="video",
        output_format="none",
        handler=detect_region,
    ),
    Route(
        pipeline="video_link",
        stage="sample_frames",
        input_subtype="video",
        output_format="none",
        handler=sample_frames,
    ),
    Route(
        pipeline="video_link",
        stage="ocr_hardsub",
        input_subtype="video",
        output_format="none",
        handler=ocr_hardsub,
    ),
    Route(
        pipeline="video_link",
        stage="merge_cues",
        input_subtype="video",
        output_format="none",
        handler=merge_cues,
    ),
)
