"""Worker orchestration for the video-link pipeline (T19).

This module owns the stage handlers' core logic after ``probe_media``:

- :func:`select_subtitle` — source-language wait and candidate selection.
- :func:`download_subtitle` — download one chosen subtitle track.
- :func:`download_audio` — download one pure-audio format with budget checks.
- :func:`extract_audio` — extract one local container's audio into a WAV.
- :func:`extract_bitmap_subtitle` — extract a bitmap subtitle track's frames.
- :func:`cleanup` — remove a Job's temporary media.

It calls the existing subtitle/ASR capabilities for parsing and transcription;
it does not implement a second subtitle pipeline. Real yt-dlp and real model
weights are unavailable in this PR, so every network and media step is an
injectable seam the driver and unit tests route through a fixture server; the
packaged adapters are ``NOT VERIFIED``.

Selection follows ``docs/design/18-video-link.md`` §字幕与语言: manual tracks
before automatic captions, one allowed language per candidate, format order
``json3/srv3/vtt/srt/ttml``, and ``auto`` falls through to ASR only when no
reliable language and no candidate exist.
"""

from __future__ import annotations

import time
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Sequence

from transly_engine.protocol.errors import JobCancelled
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import (
    AUTOMATIC,
    MANUAL,
    MAX_DURATION_MS,
    AudioFormat,
    MediaError,
    MediaInfo,
    SubtitleChoice,
    SubtitleTrack,
    VideoFormat,
)

__all__ = [
    "AUDIO_TIMEOUT_SECONDS",
    "LANGUAGE_WAIT_SECONDS",
    "MAX_AUDIO_BYTES",
    "MAX_VIDEO_BYTES",
    "METADATA_TIMEOUT_SECONDS",
    "MIN_FREE_SPACE",
    "PRE_DOWNLOAD_FREE_SPACE",
    "RATE_LIMIT_COOLDOWN_SECONDS",
    "SOCKET_TIMEOUT_SECONDS",
    "STALL_TIMEOUT_SECONDS",
    "SUBTITLE_CANDIDATE_TIMEOUT_SECONDS",
    "SUBTITLE_TOTAL_TIMEOUT_SECONDS",
    "SubtitleSelection",
    "VideoPlayback",
    "assert_language_wait",
    "cleanup",
    "download_audio",
    "download_subtitle",
    "download_video",
    "extract_audio",
    "extract_bitmap_subtitle",
    "language_match_level",
    "language_wait_deadline",
    "rate_limit_remaining",
    "reset_rate_limit",
    "select_subtitle",
]

# Resource bounds (docs/design/18-video-link.md §限速、超时与代理).
MAX_AUDIO_BYTES = 2 * 1024 * 1024 * 1024  # 2 GiB
PRE_DOWNLOAD_FREE_SPACE = 512 * 1024 * 1024  # 512 MiB before any download
MIN_FREE_SPACE = 128 * 1024 * 1024  # 128 MiB mid-download floor
LANGUAGE_WAIT_SECONDS = 600  # 10 minutes for a source-language choice

# Wall-clock and socket limits the worker and real adapters observe.
RATE_LIMIT_COOLDOWN_SECONDS = 60  # 429 cooldown before a manual retry
METADATA_TIMEOUT_SECONDS = 90  # resolve_link total wall clock
SUBTITLE_CANDIDATE_TIMEOUT_SECONDS = 60  # per subtitle candidate
SUBTITLE_TOTAL_TIMEOUT_SECONDS = 180  # whole subtitle fetch
AUDIO_TIMEOUT_SECONDS = 45 * 60  # audio download wall clock
STALL_TIMEOUT_SECONDS = 60  # no-byte stall on a download
SOCKET_TIMEOUT_SECONDS = 20  # single socket connect/read

# Best-audio format filter: prefer at most 160 kbit/s, never fall back to video.
MAX_AUDIO_ABR = 160

# Playback picture budget. A 1080p ten-minute video is typically 100-300 MiB;
# the cap keeps one Job from filling the data volume. A picture over the cap is
# best-effort skipped, not a Job failure: subtitles still translate.
MAX_VIDEO_BYTES = 2 * 1024 * 1024 * 1024
MAX_VIDEO_HEIGHT = 1080

# A downloader writes the URL's body to ``work_dir`` and returns the path.
Downloader = Callable[[str, Path, tuple[tuple[str, str], ...]], Path]
# An ffmpeg runner executes ``args`` in ``work_dir`` and returns exit code.
FFmpeg = Callable[[Sequence[str], Path], int]
# A free-space probe returns the available bytes on the work directory's volume.
FreeSpace = Callable[[Path], int]

# Per-process 429 cooldown (docs/design/18-video-link.md §限速、超时与代理): one
# rate-limited download pauses every later download until 60 s have elapsed. The
# worker is single-threaded per Job, so a module-level timestamp is the whole
# gate; it never grows into per-URL state.
_rate_limited_at: float | None = None


def rate_limit_remaining(now: float) -> float | None:
    """Seconds left on the 429 cooldown, or ``None`` when it has expired."""

    if _rate_limited_at is None:
        return None
    remaining = RATE_LIMIT_COOLDOWN_SECONDS - (now - _rate_limited_at)
    return remaining if remaining > 0 else None


def reset_rate_limit() -> None:
    """Clear the cooldown so a test or a fresh Job can start clean."""

    global _rate_limited_at
    _rate_limited_at = None


def _mark_rate_limited(now: float) -> None:
    global _rate_limited_at
    _rate_limited_at = now


def _enforce_rate_limit(clock: Callable[[], float]) -> None:
    remaining = rate_limit_remaining(clock())
    if remaining is not None:
        raise MediaError(
            VideoLinkError.RATE_LIMITED,
            detail=f"rate limited; retry in {max(1, int(remaining))}s",
        )


def language_wait_deadline(now: float) -> float:
    """The monotonic deadline by which a source-language choice must arrive."""

    return now + LANGUAGE_WAIT_SECONDS


def assert_language_wait(deadline: float, now: float) -> None:
    """Raise ``VL_TIMEOUT`` once an unresolved source-language wait has expired.

    Rule 2 of ``docs/design/18-video-link.md`` §字幕与语言: a multi-language
    wait with no reliable original language expires after 10 minutes and never
    silently falls through to ASR.
    """

    if now >= deadline:
        raise MediaError(VideoLinkError.TIMEOUT, detail="source language choice timed out")


@dataclass(frozen=True, slots=True)
class SubtitleSelection:
    """The outcome of source-language selection.

    ``choice`` is the single track to download, or ``None`` to fall through to
    the next source. ``required_languages`` is non-empty when the worker must
    wait for the user to pick one of the listed languages before continuing
    (``auto`` with several manual tracks and no reliable original language).
    """

    choice: SubtitleChoice | None
    required_languages: tuple[str, ...] = ()
    # The full ordered candidate list for the selected language. The caller
    # retries the next candidate when one yields no cue (an empty VTT, an
    # invalid time field or an unsupported format) before falling through.
    candidates: tuple[SubtitleChoice, ...] = ()


def _canonical(tag: str) -> str:
    return tag.strip().lower().replace("_", "-")


def _parts(tag: str) -> tuple[str, str | None]:
    """Split a canonical BCP47 tag into (base, script-or-None)."""

    parts = _canonical(tag).split("-")
    base = parts[0]
    script = next(
        (part for part in parts[1:] if len(part) == 4 and part[:1].isalpha() and part[1:].isalpha()),
        None,
    )
    return base, script


def language_match_level(user: str, candidate: str) -> int | None:
    """Rank a candidate against a user's source language.

    Returns ``0`` for an exact match, ``1`` for the same script and a region
    variant, ``2`` for the same base language, or ``None`` when the candidate is
    outside the allowed set. Explicit script mismatch never matches
    (``zh-Hans`` does not match ``zh-Hant``).
    """

    user_tag = _canonical(user)
    candidate_tag = _canonical(candidate)
    if user_tag == candidate_tag:
        return 0
    user_base, user_script = _parts(user_tag)
    candidate_base, candidate_script = _parts(candidate_tag)
    if user_base != candidate_base:
        return None
    if (
        user_script is not None
        and candidate_script is not None
        and user_script != candidate_script
    ):
        return None
    if user_script is not None and candidate_script is not None:
        return 1
    return 2


def _best_format(track: SubtitleTrack) -> str | None:
    """The first supported subtitle format in the fixed preference order."""

    for preferred in ("json3", "srv3", "vtt", "srt", "ttml"):
        if preferred in track.formats:
            return preferred
    return None


def _allowed_languages(info: MediaInfo) -> tuple[str, ...]:
    return tuple(sorted({track.language for track in info.subtitles}))


def _original_language(info: MediaInfo) -> str | None:
    """The most reliable original audio language, or ``None``."""

    if info.language:
        return info.language
    for track in info.automatic_captions:
        if track.language:
            return track.language
    return None


def _candidates_in_language(info: MediaInfo, language: str) -> tuple[SubtitleChoice, ...]:
    """Every actionable candidate matching ``language``, manual before automatic.

    ``None`` when no track matches. The order is the fixed selection order from
    ``docs/design/18-video-link.md`` §字幕与语言: manual tracks before automatic
    captions, exact match before variant before base, then canonical tag order.
    """

    ranked: list[tuple[int, int, str, SubtitleTrack]] = []
    for source_order, (source, tracks) in enumerate(
        ((MANUAL, info.subtitles), (AUTOMATIC, info.automatic_captions))
    ):
        for track in tracks:
            level = language_match_level(language, track.language)
            if level is None:
                continue
            ranked.append((source_order, level, _canonical(track.language), track))
    ranked.sort(key=lambda item: (item[0], item[1], item[2]))
    choices: list[SubtitleChoice] = []
    for _source_order, _level, _tag, track in ranked:
        fmt = _best_format(track)
        if fmt is None:
            continue
        # A local container track has no URL but carries a track index; a link
        # track must carry a download URL. Either way the choice is actionable.
        if track.url is None and track.track_index is None:
            continue
        choices.append(
            SubtitleChoice(
                language=track.language,
                source=track.source,
                format=fmt,
                url=track.url,
                track_index=track.track_index,
                http_headers=track.http_headers,
            )
        )
    return tuple(choices)


def _choose_in_language(info: MediaInfo, language: str) -> SubtitleChoice | None:
    """The first candidate in the fixed selection order, or ``None``."""

    candidates = _candidates_in_language(info, language)
    return candidates[0] if candidates else None


def select_subtitle(info: MediaInfo, source_language: str) -> SubtitleSelection:
    """Select one subtitle track, or ask for a language, or fall through.

    A concrete ``source_language`` (not ``auto``) restricts the allowed set to
    that tag. ``auto`` prefers the original audio language, then a single manual
    track, then waits when several manual tracks remain ambiguous.
    """

    manual_languages = _allowed_languages(info)
    if source_language != "auto":
        candidates = _candidates_in_language(info, source_language)
        if candidates:
            return SubtitleSelection(candidates[0], candidates=candidates)
        # A concrete source language with no matching track falls through to
        # the next source (graphic/hardsub/audio); never download a translation.
        return SubtitleSelection(None)

    original = _original_language(info)
    if original is not None:
        candidates = _candidates_in_language(info, original)
        if candidates:
            return SubtitleSelection(candidates[0], candidates=candidates)
    if len(manual_languages) == 1:
        candidates = _candidates_in_language(info, manual_languages[0])
        if candidates:
            return SubtitleSelection(candidates[0], candidates=candidates)
    if len(manual_languages) > 1:
        return SubtitleSelection(None, required_languages=manual_languages)
    # One automatic track only, no manual: still usable in auto mode.
    auto_languages = tuple(sorted({t.language for t in info.automatic_captions}))
    if len(auto_languages) == 1:
        candidates = _candidates_in_language(info, auto_languages[0])
        if candidates:
            return SubtitleSelection(candidates[0], candidates=candidates)
    return SubtitleSelection(None)


def download_subtitle(
    choice: SubtitleChoice,
    work_dir: Path,
    cancel: object,
    downloader: Downloader,
    clock: Callable[[], float] = time.monotonic,
) -> Path:
    """Download one chosen subtitle track into ``work_dir``.

    Only the selected language and format are requested; the worker never
    re-enables the other subtitle classes to let the downloader decide.
    """

    _enforce_rate_limit(clock)
    if choice.url is None:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="subtitle has no url")
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()
    try:
        return downloader(choice.url, work_dir, choice.http_headers)
    except MediaError as error:
        if error.code is VideoLinkError.RATE_LIMITED:
            _mark_rate_limited(clock())
        raise


def _audio_estimate(info: MediaInfo, fmt: AudioFormat) -> int:
    if fmt.filesize is not None:
        return int(fmt.filesize)
    duration_s = (info.duration_ms or 0) / 1000
    if duration_s <= 0:
        return MAX_AUDIO_BYTES
    # 320 kbit/s upper bound when the size is unknown.
    return int(duration_s * 320_000 / 8)


def _select_audio_format(info: MediaInfo) -> AudioFormat | None:
    formats = list(info.audio_formats)
    if not formats:
        return None
    prefer = [fmt for fmt in formats if fmt.abr is not None and fmt.abr <= MAX_AUDIO_ABR]
    pool = prefer or formats
    return min(pool, key=lambda fmt: fmt.abr if fmt.abr is not None else 10_000)


@dataclass(frozen=True, slots=True)
class VideoPlayback:
    """One downloaded and muxed picture, plus the audio file it reused."""

    path: Path
    mime_type: str
    width: int | None
    height: int | None
    duration_ms: int | None
    audio_path: Path | None = None


def _is_avc(fmt: VideoFormat) -> bool:
    codec = fmt.vcodec.lower()
    return "avc" in codec or "h264" in codec


def _video_target_ext(fmt: VideoFormat) -> str:
    declared = fmt.ext.lower()
    if declared in ("mp4", "m4v", "mov"):
        return "mp4"
    if declared == "webm":
        return "webm"
    if declared == "mkv":
        return "mkv"
    codec = fmt.vcodec.lower()
    if any(marker in codec for marker in ("vp8", "vp9", "vp09")):
        return "webm"
    return "mp4"


def _video_mime(ext: str) -> str:
    return {
        "mp4": "video/mp4",
        "webm": "video/webm",
        "mkv": "video/x-matroska",
    }.get(ext, "video/mp4")


def _select_video_format(info: MediaInfo) -> VideoFormat | None:
    """Pick one playable picture, preferring an AVC stream at or below 1080p.

    A combined format (video plus audio) is the cheapest path because it needs
    no mux. If the site only exposes DASH, the best AVC video-only stream is
    paired with the same audio format the ASR path uses.
    """

    formats = [fmt for fmt in info.video_formats if fmt.url]
    if not formats:
        return None
    combined = [fmt for fmt in formats if fmt.acodec not in ("", "none")]
    pool = combined or [fmt for fmt in formats if fmt.acodec in ("", "none")]
    if not pool:
        return None

    def rank(fmt: VideoFormat) -> tuple[int, int, int, float]:
        height = fmt.height or 0
        within = 1 if height and height <= MAX_VIDEO_HEIGHT else 0
        return (1 if _is_avc(fmt) else 0, within, height, fmt.tbr or 0.0)

    return max(pool, key=rank)


def _video_estimate(info: MediaInfo, video: VideoFormat, audio: AudioFormat | None) -> int:
    estimated = video.filesize or 0
    if estimated <= 0:
        duration_s = (info.duration_ms or 0) / 1000
        height = video.height or 720
        # A conservative H.264 bitrate ladder when the extractor omits sizes.
        bitrate = 4_500_000 if height > 720 else 2_500_000
        estimated = int(duration_s * bitrate / 8)
    if audio is not None:
        if audio.filesize is not None:
            estimated += int(audio.filesize)
        else:
            duration_s = (info.duration_ms or 0) / 1000
            estimated += int(duration_s * 160_000 / 8)
    return estimated


def download_video(
    info: MediaInfo,
    work_dir: Path,
    cancel: object,
    downloader: Downloader,
    ffmpeg: FFmpeg,
    space: FreeSpace,
    clock: Callable[[], float] = time.monotonic,
) -> VideoPlayback:
    """Download one picture for playback, muxing DASH streams when needed.

    This is a best-effort cache, not a subtitle source: a missing, oversized or
    unmergeable picture raises a classified ``MediaError`` that the caller turns
    into "playback unavailable" without failing the Job.
    """

    _enforce_rate_limit(clock)
    if info.duration_ms is not None and info.duration_ms > MAX_DURATION_MS:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="media exceeds 4 hours")
    video = _select_video_format(info)
    if video is None:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="no playable video format")
    combined = video.acodec not in ("", "none")
    audio = None if combined else _select_audio_format(info)
    estimated = _video_estimate(info, video, audio)
    if estimated > MAX_VIDEO_BYTES:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="picture exceeds 2 GiB")
    duration_s = (info.duration_ms or 0) / 1000
    needed = estimated + int(duration_s * 32_000) + PRE_DOWNLOAD_FREE_SPACE
    _require_free_space(space, work_dir, needed)
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()

    ext = _video_target_ext(video)
    try:
        video_path = downloader(video.url, work_dir, video.http_headers)
        audio_path = None
        if audio is not None:
            audio_path = downloader(audio.url, work_dir, audio.http_headers)
    except MediaError as error:
        if error.code is VideoLinkError.RATE_LIMITED:
            _mark_rate_limited(clock())
        raise
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()

    target = work_dir / f"playback-{video.width or 0}x{video.height or 0}.{ext}"
    args = ["ffmpeg", "-nostdin", "-y", "-i", str(video_path)]
    if audio_path is not None:
        args.extend(["-i", str(audio_path)])
    args.extend(["-c", "copy"])
    if ext == "mp4":
        args.extend(["-movflags", "+faststart"])
    args.append(str(target))
    code = ffmpeg(tuple(args), work_dir)
    if code != 0 or not target.is_file():
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="picture mux failed")
    return VideoPlayback(
        path=target,
        mime_type=_video_mime(ext),
        width=video.width,
        height=video.height,
        duration_ms=info.duration_ms,
        audio_path=audio_path,
    )


def _require_free_space(space: FreeSpace, work_dir: Path, needed: int) -> None:
    available = space(work_dir)
    if available < needed:
        raise MediaError(VideoLinkError.DISK_FULL, detail="insufficient free space")


def download_audio(
    info: MediaInfo,
    work_dir: Path,
    cancel: object,
    downloader: Downloader,
    space: FreeSpace,
    clock: Callable[[], float] = time.monotonic,
) -> Path:
    """Download the best pure-audio format, guarded by the fixed budgets.

    No pure-audio format is ``VL_NO_AUDIO_FORMAT`` (never a video fallback).
    Audio over 2 GiB or a media over 4 hours is ``VL_MEDIA_TOO_LARGE``. Free
    space must cover the estimated audio plus a per-second margin plus 512 MiB.
    """

    _enforce_rate_limit(clock)
    if info.duration_ms is not None and info.duration_ms > MAX_DURATION_MS:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="media exceeds 4 hours")
    fmt = _select_audio_format(info)
    if fmt is None:
        raise MediaError(VideoLinkError.NO_AUDIO_FORMAT, detail="no pure-audio format")
    estimated = _audio_estimate(info, fmt)
    if estimated > MAX_AUDIO_BYTES:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="audio exceeds 2 GiB")
    duration_s = (info.duration_ms or 0) / 1000
    needed = estimated + int(duration_s * 32_000) + PRE_DOWNLOAD_FREE_SPACE
    _require_free_space(space, work_dir, needed)
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()
    try:
        return downloader(fmt.url, work_dir, fmt.http_headers)
    except MediaError as error:
        if error.code is VideoLinkError.RATE_LIMITED:
            _mark_rate_limited(clock())
        raise


def extract_audio(media_path: str, work_dir: Path, ffmpeg: FFmpeg) -> Path:
    """Extract a local container's audio into a 16 kHz mono PCM WAV."""

    output = work_dir / "extracted.wav"
    args = (
        "ffmpeg", "-nostdin", "-i", media_path, "-vn", "-ac", "1",
        "-ar", "16000", "-c:a", "pcm_s16le", str(output),
    )
    code = ffmpeg(args, work_dir)
    if code != 0 or not output.is_file():
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="audio extraction failed")
    return output


def extract_bitmap_subtitle(media_path: str, track_index: int, work_dir: Path, ffmpeg: FFmpeg) -> tuple[Path, ...]:
    """Extract a bitmap subtitle track's frames and PTS into ``work_dir``."""

    pattern = work_dir / "bitmap"
    args = (
        "ffmpeg", "-nostdin", "-i", media_path, "-map", f"0:{track_index}",
        str(pattern),
    )
    code = ffmpeg(args, work_dir)
    frames = sorted(work_dir.glob("bitmap*"))
    if code != 0 or not frames:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="bitmap extraction failed")
    return tuple(frames)


def cleanup(work_dir: Path) -> None:
    """Remove a Job's temporary media directory.

    An already-gone root is a no-op; a directory that cannot be removed is a
    ``VL_CLEANUP_FAILED`` so the caller never reports success while temporary
    media remains.
    """

    import shutil

    if not work_dir.is_dir() and not work_dir.is_symlink():
        return
    try:
        shutil.rmtree(work_dir)
    except OSError as error:
        raise MediaError(
            VideoLinkError.CLEANUP_FAILED, detail="temporary media could not be removed"
        ) from error
