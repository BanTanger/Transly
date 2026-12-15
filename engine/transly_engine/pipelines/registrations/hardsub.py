
from __future__ import annotations

import json
import os
import time
from collections.abc import Mapping
from contextlib import closing
from dataclasses import asdict, dataclass, replace
from pathlib import Path
from typing import Any

from transly_engine.hardsub import (
    MergeCue,
    Region,
    SampledFrame,
    assemble_cues,
    dedupe_frames,
    difference_hash,
    normalize_text,
    region_to_pixels,
    merge_cues as merge_cues_fn,
    suggest_regions,
    validate_region,
)
from transly_engine.hardsub import fixtures as hardsub_fixtures
from transly_engine.hardsub.ocr import SubtitleReader
from transly_engine.hardsub.sampling import DEFAULT_FPS
from transly_engine.ocr import DependencyError as OcrDependencyError, MissingModelError, OcrError, resolve_model_assets
from transly_engine.ocr.model_assets import MODEL_IDS, RAPID_OCR
from transly_engine.pipelines.registry import Route
from transly_engine.protocol.components import component_of
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable, JobCancelled
from transly_engine.video.adapters import DependencyError as VideoDependencyError, stream_video_frames
from transly_engine.video.resolve import MediaError, probe_local_file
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
    automatic: bool = False
    started: float = 0.0
    ocr_count: int = 0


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
    """An explicit box overrides the optional bottom band of a downloaded link."""
    region = _read_region(_workspace(), context.job_id)
    automatic = region is None
    if automatic:
        video = _video._job(context)
        if video.info.kind != "link" or not video.video_path:
            raise CapabilityUnavailable("no playback picture or confirmed region")
        region = Region(0.0, 0.72, 1.0, 0.98)
    width, height = _frame_size(context)
    reasons = validate_region(region, frame_width=width, frame_height=height)
    if reasons:
        _region_invalid("; ".join(reasons))
    _JOBS[context.job_id] = _Job(region=region, automatic=automatic)
    _write_artifact(context, "detect_region", {"region": asdict(region), "automatic": automatic})
    return {}


def release(job_id: str) -> None:
    _JOBS.pop(job_id, None)


def _picture(context: Any) -> str:
    ref = _video._video_ref(context)
    if ref and ref.get("url") and not ref.get("media_path"):
        path = _video._job(context).video_path
        if not path:
            raise CapabilityUnavailable("no downloaded video")
        return str(path)
    return _video._media_path(context)


def sample_frames(context: Any) -> Mapping[str, Any]:
    job = _job(context)
    if job.region is None:
        raise CapabilityUnavailable("hardsub region has not been confirmed")
    cancel = getattr(context, "cancel", None)
    if cancel is not None and cancel.is_set():
        raise JobCancelled()
    started = time.monotonic()
    media_path = _picture(context)
    store = hardsub_fixtures.test_fixtures_dir()
    if store is None:
        frames, count = _real_sample_frames(media_path, cancel, job.region)
    else:
        try:
            frames = dedupe_frames(hardsub_fixtures.HardsubFixtureStore(store).frames(Path(media_path).stem))
        except ValueError as error:
            raise CapabilityUnavailable("no subtitle frames for this playback") from error
        count = len(frames)
    job.frames = tuple(frames)
    job.sampled = True
    job.ocr_count = count
    job.started = started
    _write_artifact(context, "sample_frames", {
        "sampled": len(frames), "pts": [frame.pts_ms for frame in frames], "ocr_count": count,
    })
    return {}


def _real_sample_frames(path: str, cancel: Any, region: Region) -> tuple[list[SampledFrame], int]:
    from PIL import Image

    root = _env("TRANSLY_MODEL_ASSETS")
    if not root:
        raise CapabilityUnavailable("subtitle OCR weights are not installed", component=RAPID_OCR.model_id)
    try:
        reader = SubtitleReader(resolve_model_assets(Path(root)))
        info = probe_local_file(path, cancel, prober=_video._adapters()["prober"])
        if not info.width or not info.height:
            _region_invalid("no picture dimensions")
        reasons = validate_region(region, frame_width=info.width, frame_height=info.height)
        if reasons:
            _region_invalid("; ".join(reasons))
        x, y, right, bottom = region_to_pixels(region, info.width, info.height)
        width, height = right - x, bottom - y
        scale = min(1.0, (256 * 1024 / (width * height)) ** 0.5)
        size = (max(1, int(width * scale)), max(1, int(height * scale)))
        if size[0] < 32 or size[1] < 8:
            _region_invalid("the crop cannot be sampled at this aspect ratio")
        # fps resamples by input PTS onto a 1/fps timebase starting at zero.
        filters = (f"fps={DEFAULT_FPS}:start_time=0,crop={width}:{height}:{x}:{y}:exact=1,"
                   f"scale={size[0]}:{size[1]}")
        args = ("-fflags", "+genpts", "-i", path, "-map", "0:v:0", "-vf", filters,
                "-t", "14400", "-pix_fmt", "gray", "-f", "rawvideo", "pipe:1")
        frames = []
        previous = None
        count = 0
        with closing(stream_video_frames(args, frame_size=size[0] * size[1])) as stream:
            for index, raw in enumerate(stream):
                if cancel is not None and cancel.is_set():
                    raise JobCancelled()
                image = Image.frombytes("L", size, raw)
                gray = image.resize((32, 8)).tobytes()
                digest = difference_hash([gray[i:i+32] for i in range(0, len(gray), 32)])
                sample = SampledFrame(index * 1000 // DEFAULT_FPS, digest)
                if previous is None or previous.dhash != digest:
                    previous = reader.read(image, region, sample)
                    count += 1
                frames.append(replace(previous, pts_ms=sample.pts_ms))
        return frames, count
    except (VideoDependencyError, OcrDependencyError, MissingModelError) as error:
        component = component_of(error)
        if isinstance(error, MissingModelError) and component not in MODEL_IDS:
            component = None
        raise CapabilityUnavailable(str(error), component=component) from error
    except (OcrError, OSError) as error:
        raise CapabilityUnavailable("subtitle OCR unavailable") from error
    except MediaError as error:
        _video._failure(error)


def _stable_candidate(frames: tuple[SampledFrame, ...]) -> list[SampledFrame]:
    eligible = [f for f in frames if f.box and f.confidence >= 0.7
                and abs((f.box[0] + f.box[2]) / 2 - 0.5) <= 0.2
                and any(c.isalpha() for c in (f.text or ""))]
    for candidate in suggest_regions(eligible):
        selected = [f for f in eligible if f.box and candidate.y0 <= f.box[1]
                    and f.box[3] <= candidate.y1 and candidate.x0 <= f.box[0]
                    and f.box[2] <= candidate.x1]
        cues, _ = assemble_cues(selected)
        if len({normalize_text(cue.text) for cue in cues}) >= 2:
            return selected
    return []


def ocr_hardsub(context: Any) -> Mapping[str, Any]:
    job = _job(context)
    if not job.sampled:
        raise CapabilityUnavailable("hardsub frames have not been sampled")
    if any(frame.text is None for frame in job.frames):
        raise CapabilityUnavailable("subtitle OCR weights are not installed", component=RAPID_OCR.model_id)
    recognized = _stable_candidate(job.frames) if job.automatic else job.frames
    skipped = sum(not frame.text for frame in job.frames)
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
            "report": _report(job.started, job.ocr_count, skipped),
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
    """Return detected candidates without promoting them to a confirmed box."""
    store = hardsub_fixtures.test_fixtures_dir()
    if store is None:
        frames = _job(context).frames
        if not frames:
            raise CapabilityUnavailable("no sampled frames")
    else:
        frames = hardsub_fixtures.HardsubFixtureStore(store).frames(Path(_picture(context)).stem)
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
