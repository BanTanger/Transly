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

from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Sequence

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
)

__all__ = [
    "LANGUAGE_WAIT_SECONDS",
    "MAX_AUDIO_BYTES",
    "MIN_FREE_SPACE",
    "PRE_DOWNLOAD_FREE_SPACE",
    "SubtitleSelection",
    "cleanup",
    "download_audio",
    "download_subtitle",
    "extract_audio",
    "extract_bitmap_subtitle",
    "language_match_level",
    "select_subtitle",
]

# Resource bounds (docs/design/18-video-link.md §限速、超时与代理).
MAX_AUDIO_BYTES = 2 * 1024 * 1024 * 1024  # 2 GiB
PRE_DOWNLOAD_FREE_SPACE = 512 * 1024 * 1024  # 512 MiB before any download
MIN_FREE_SPACE = 128 * 1024 * 1024  # 128 MiB mid-download floor
LANGUAGE_WAIT_SECONDS = 600  # 10 minutes for a source-language choice

# Best-audio format filter: prefer at most 160 kbit/s, never fall back to video.
MAX_AUDIO_ABR = 160

# A downloader writes the URL's body to ``work_dir`` and returns the path.
Downloader = Callable[[str, Path], Path]
# An ffmpeg runner executes ``args`` in ``work_dir`` and returns exit code.
FFmpeg = Callable[[Sequence[str], Path], int]
# A free-space probe returns the available bytes on the work directory's volume.
FreeSpace = Callable[[Path], int]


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


def _choose_in_language(info: MediaInfo, language: str) -> SubtitleChoice | None:
    """Choose the best manual-then-automatic track matching ``language``."""

    candidates: list[tuple[int, str, SubtitleTrack]] = []
    for source, tracks in ((MANUAL, info.subtitles), (AUTOMATIC, info.automatic_captions)):
        for track in tracks:
            level = language_match_level(language, track.language)
            if level is None:
                continue
            candidates.append((level, _canonical(track.language), track))
    if not candidates:
        return None
    # Manual before automatic: rank manual tracks first, then automatic.
    candidates.sort(key=lambda item: (0 if item[2].source == MANUAL else 1, item[0], item[1]))
    for _level, _tag, track in candidates:
        fmt = _best_format(track)
        if fmt is None:
            continue
        # A local container track has no URL but carries a track index; a link
        # track must carry a download URL. Either way the choice is actionable.
        if track.url is None and track.track_index is None:
            continue
        return SubtitleChoice(
            language=track.language,
            source=track.source,
            format=fmt,
            url=track.url,
            track_index=track.track_index,
        )
    return None


def select_subtitle(info: MediaInfo, source_language: str) -> SubtitleSelection:
    """Select one subtitle track, or ask for a language, or fall through.

    A concrete ``source_language`` (not ``auto``) restricts the allowed set to
    that tag. ``auto`` prefers the original audio language, then a single manual
    track, then waits when several manual tracks remain ambiguous.
    """

    manual_languages = _allowed_languages(info)
    if source_language != "auto":
        choice = _choose_in_language(info, source_language)
        if choice is not None:
            return SubtitleSelection(choice)
        # A concrete source language with no matching track falls through to
        # the next source (graphic/hardsub/audio); never download a translation.
        return SubtitleSelection(None)

    original = _original_language(info)
    if original is not None:
        choice = _choose_in_language(info, original)
        if choice is not None:
            return SubtitleSelection(choice)
    if len(manual_languages) == 1:
        choice = _choose_in_language(info, manual_languages[0])
        if choice is not None:
            return SubtitleSelection(choice)
    if len(manual_languages) > 1:
        return SubtitleSelection(None, required_languages=manual_languages)
    # One automatic track only, no manual: still usable in auto mode.
    auto_languages = tuple(sorted({t.language for t in info.automatic_captions}))
    if len(auto_languages) == 1:
        choice = _choose_in_language(info, auto_languages[0])
        if choice is not None:
            return SubtitleSelection(choice)
    return SubtitleSelection(None)


def download_subtitle(
    choice: SubtitleChoice,
    work_dir: Path,
    cancel: object,
    downloader: Downloader,
) -> Path:
    """Download one chosen subtitle track into ``work_dir``.

    Only the selected language and format are requested; the worker never
    re-enables the other subtitle classes to let the downloader decide.
    """

    if choice.url is None:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="subtitle has no url")
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise MediaError(VideoLinkError.TIMEOUT, detail="cancelled before subtitle download")
    return downloader(choice.url, work_dir)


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
) -> Path:
    """Download the best pure-audio format, guarded by the fixed budgets.

    No pure-audio format is ``VL_NO_AUDIO_FORMAT`` (never a video fallback).
    Audio over 2 GiB or a media over 4 hours is ``VL_MEDIA_TOO_LARGE``. Free
    space must cover the estimated audio plus a per-second margin plus 512 MiB.
    """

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
        raise MediaError(VideoLinkError.TIMEOUT, detail="cancelled before audio download")
    return downloader(fmt.url, work_dir)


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
    """Remove a Job's temporary media directory, ignoring an already-gone root."""

    import shutil

    if work_dir.is_dir():
        shutil.rmtree(work_dir, ignore_errors=True)
