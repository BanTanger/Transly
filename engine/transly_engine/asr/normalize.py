"""Controlled audio normalization and pre-transcription media validation.

The adapter never trusts a file extension: it decodes the media (WAV through the
standard library, every other container through ffmpeg/ffprobe) and refuses an
empty, corrupt, encrypted or audio-track-less file before any VAD or ASR runs. A
sidecar or embedded text subtitle short-circuits the audio path so the pipeline
routes to the subtitle capability instead, which keeps the ASR invocation count
at zero.
"""

from __future__ import annotations

import shutil
import subprocess
import wave
from dataclasses import dataclass
from pathlib import Path

from .errors import (
    DependencyError,
    EmptyMediaError,
    NoAudioTrackError,
    UnsupportedMediaError,
)

__all__ = ["NormalizedAudio", "normalize_media", "sidecar_subtitle"]

TARGET_SAMPLE_RATE = 16000
TARGET_CHANNELS = 1
TARGET_SAMPLE_WIDTH = 2  # 16-bit


def sidecar_subtitle(path: Path) -> Path | None:
    """A UTF-8 ``.srt`` beside the media with the same stem, or ``None``."""

    candidates = list(path.parent.glob(f"{path.stem}.*.srt"))
    candidates.append(path.with_suffix(".srt"))
    for candidate in candidates:
        if candidate.is_file() and candidate.stat().st_size > 0:
            return candidate
    return None


def _ffprobe_available() -> str | None:
    return shutil.which("ffprobe")


def _ffmpeg_available() -> str | None:
    return shutil.which("ffmpeg")


def _probe_container(path: Path) -> dict[str, bool]:
    """Probe a non-WAV container for audio/subtitle tracks and encryption.

    A missing ffprobe is a ``DependencyError``, not a fabricated "no audio".
    """

    ffprobe = _ffprobe_available()
    if ffprobe is None:
        raise DependencyError("ffprobe")
    try:
        result = subprocess.run(
            [
                ffprobe,
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "json",
                str(path),
            ],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise UnsupportedMediaError() from error
    if result.returncode != 0:
        # ffprobe fails on encrypted or corrupt media; the extension alone is
        # never treated as a successful decode.
        raise UnsupportedMediaError()
    import json

    try:
        probe = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise UnsupportedMediaError() from error
    codec_types = {
        stream.get("codec_type")
        for stream in probe.get("streams", [])
        if isinstance(stream, dict)
    }
    return {
        "has_audio": "audio" in codec_types,
        "has_subtitle": "subtitle" in codec_types,
    }


def _read_wav(path: Path) -> bytes:
    """Decode a WAV to 16 kHz mono 16-bit PCM, or raise ``UnsupportedMediaError``."""

    try:
        with wave.open(str(path), "rb") as handle:
            channels = handle.getnchannels()
            sample_width = handle.getsampwidth()
            frame_rate = handle.getframerate()
            frames = handle.readframes(handle.getnframes())
    except (wave.Error, EOFError, OSError) as error:
        raise UnsupportedMediaError() from error
    if channels < 1 or sample_width < 1 or frame_rate < 1 or not frames:
        raise UnsupportedMediaError()
    if channels == TARGET_CHANNELS and sample_width == TARGET_SAMPLE_WIDTH and frame_rate == TARGET_SAMPLE_RATE:
        return frames
    # Resample/remix is the ffmpeg path's job; a mismatched WAV is still
    # decoded through ffmpeg so the adapter never silently drops channels.
    ffmpeg = _ffmpeg_available()
    if ffmpeg is None:
        raise DependencyError("ffmpeg")
    return _decode_with_ffmpeg(path, ffmpeg)


def _decode_with_ffmpeg(path: Path, ffmpeg: str) -> bytes:
    try:
        result = subprocess.run(
            [
                ffmpeg,
                "-v",
                "error",
                "-i",
                str(path),
                "-f",
                "s16le",
                "-ac",
                str(TARGET_CHANNELS),
                "-ar",
                str(TARGET_SAMPLE_RATE),
                "-",
            ],
            capture_output=True,
            timeout=60,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise UnsupportedMediaError() from error
    if result.returncode != 0 or not result.stdout:
        raise UnsupportedMediaError()
    return result.stdout


@dataclass(frozen=True, slots=True)
class NormalizedAudio:
    """Decoded 16 kHz mono 16-bit PCM plus the subtitle-precedence signal."""

    pcm: bytes
    sample_rate: int
    duration_ms: int
    has_text_subtitle: bool


def normalize_media(path: Path) -> NormalizedAudio:
    """Validate and decode one granted media file before transcription."""

    if not path.is_file():
        raise UnsupportedMediaError()
    if path.stat().st_size == 0:
        raise EmptyMediaError()

    sidecar = sidecar_subtitle(path)
    if sidecar is not None:
        # A sidecar text subtitle short-circuits the audio path entirely; the
        # ASR adapter is never invoked.
        return NormalizedAudio(
            pcm=b"",
            sample_rate=TARGET_SAMPLE_RATE,
            duration_ms=0,
            has_text_subtitle=True,
        )

    if path.suffix.lower() == ".wav":
        pcm = _read_wav(path)
        duration_ms = len(pcm) * 1000 // (TARGET_SAMPLE_RATE * TARGET_SAMPLE_WIDTH)
        return NormalizedAudio(
            pcm=pcm,
            sample_rate=TARGET_SAMPLE_RATE,
            duration_ms=duration_ms,
            has_text_subtitle=False,
        )

    probe = _probe_container(path)
    if probe["has_subtitle"]:
        # An embedded text subtitle is available; route to the subtitle path.
        return NormalizedAudio(
            pcm=b"",
            sample_rate=TARGET_SAMPLE_RATE,
            duration_ms=0,
            has_text_subtitle=True,
        )
    if not probe["has_audio"]:
        raise NoAudioTrackError()
    ffmpeg = _ffmpeg_available()
    if ffmpeg is None:
        raise DependencyError("ffmpeg")
    pcm = _decode_with_ffmpeg(path, ffmpeg)
    duration_ms = len(pcm) * 1000 // (TARGET_SAMPLE_RATE * TARGET_SAMPLE_WIDTH)
    return NormalizedAudio(
        pcm=pcm,
        sample_rate=TARGET_SAMPLE_RATE,
        duration_ms=duration_ms,
        has_text_subtitle=False,
    )
