"""Fixture seam for the video pipeline (T19).

Real extractors, real browsers and real model weights are unavailable in this
PR. The developer driver and the unit tests route the media probe and the
subtitle/audio downloads through a local fixture directory that stands in for a
remote server: ``configure_test_fixtures`` points the seam at that directory,
and the adapters below read media metadata and media bytes from it. The same
seam injects the fixed fault vocabulary so the error mapping can be exercised
without a network.

Nothing here is reachable in a product engine: the seam is enabled only when the
engine is launched with ``--test-fixtures <dir>`` (the same explicit argument
the ASR/OCR/image seams use), and ``test_fixtures_dir`` returns ``None``
otherwise.
"""

from __future__ import annotations

import json
import shutil
from collections.abc import Callable
from pathlib import Path

from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import (
    AUTOMATIC,
    MANUAL,
    AudioFormat,
    MediaError,
    MediaInfo,
    SubtitleTrack,
    VideoFormat,
    assert_public_addresses,
)

__all__ = [
    "FixtureMediaStore",
    "configure_test_fixtures",
    "fixture_downloader",
    "fixture_extractor",
    "fixture_ffmpeg",
    "fixture_prober",
    "test_fixtures_dir",
]

_TEST_FIXTURES_DIR: Path | None = None

# Fault names the fixture metadata may carry, mapped to the closed VL_* code.
_FAULTS = {
    "login_required": VideoLinkError.LOGIN_REQUIRED,
    "region_restricted": VideoLinkError.REGION_RESTRICTED,
    "rate_limited": VideoLinkError.RATE_LIMITED,
    "timeout": VideoLinkError.TIMEOUT,
    "network": VideoLinkError.NETWORK,
    "extraction_failed": VideoLinkError.EXTRACTION_FAILED,
    "no_audio_format": VideoLinkError.NO_AUDIO_FORMAT,
}

# Download-time faults, addressed by URL fragment name.
_DOWNLOAD_FAULTS = {
    "401": VideoLinkError.LOGIN_REQUIRED,
    "403": VideoLinkError.LOGIN_REQUIRED,
    "429": VideoLinkError.RATE_LIMITED,
    "timeout": VideoLinkError.TIMEOUT,
}


def configure_test_fixtures(directory: Path | str | None) -> None:
    """Set (or clear) the fixture directory for the synthetic video seam."""

    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    """The configured fixture directory, or ``None`` in a product engine."""

    return _TEST_FIXTURES_DIR


class FixtureMediaStore:
    """Read media metadata and bytes from a fixture directory."""

    def __init__(self, root: Path) -> None:
        self.root = root

    def info(self, key: str) -> dict:
        path = self.root / "media" / f"{key}.info.json"
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise MediaError(
                VideoLinkError.EXTRACTION_FAILED, detail=f"fixture {key} unreadable"
            ) from error

    def bytes(self, name: str) -> bytes:
        path = self.root / "media" / name
        try:
            return path.read_bytes()
        except OSError as error:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail=f"fixture {name} unreadable") from error


def _url_key(url: str) -> str:
    """The last non-empty path segment, used to name the fixture metadata."""

    path = url.split("?")[0].rstrip("/")
    segment = path.rsplit("/", 1)[-1] if "/" in path else path
    return segment or "index"


def _apply_fault(info: dict) -> None:
    fault = info.get("fault")
    if not fault:
        return
    code = _FAULTS.get(fault)
    if code is None:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail=f"unknown fixture fault {fault}")
    raise MediaError(code, detail=f"fixture fault {fault}")


def fixture_extractor(store: FixtureMediaStore):
    """A link extractor that reads one fixture metadata document per URL.

    The per-hop public-network gate is exercised through ``redirect_to``: when
    a fixture marks its target as a private/loopback address, the extractor
    refuses it exactly like the real adapter refuses a redirect.
    """

    def extract(url: str, _browser: str) -> MediaInfo:
        info = store.info(_url_key(url))
        _apply_fault(info)
        redirect = info.get("redirect_to")
        if redirect:
            assert_public_addresses([redirect])
        kind = info.get("kind", "video")
        if kind in ("playlist", "multi_video") or "entries" in info:
            raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail=f"{kind} collection")
        if kind != "video":
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail=f"unsupported kind {kind}")
        if info.get("is_live"):
            raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="live media")
        subtitles = tuple(
            SubtitleTrack(
                language=track["language"],
                source=MANUAL,
                formats=tuple(track.get("formats", ())),
                url=track.get("url"),
            )
            for track in info.get("subtitles", ())
        )
        automatic = tuple(
            SubtitleTrack(
                language=track["language"],
                source=AUTOMATIC,
                formats=tuple(track.get("formats", ())),
                url=track.get("url"),
            )
            for track in info.get("automatic_captions", ())
        )
        audio = tuple(
            AudioFormat(
                url=fmt["url"],
                abr=fmt.get("abr"),
                filesize=fmt.get("filesize"),
            )
            for fmt in info.get("audio_formats", ())
        )
        video = tuple(
            VideoFormat(
                url=fmt["url"],
                width=fmt.get("width"),
                height=fmt.get("height"),
                filesize=fmt.get("filesize"),
                vcodec=fmt.get("vcodec", ""),
                acodec=fmt.get("acodec", ""),
                ext=fmt.get("ext", ""),
                tbr=fmt.get("tbr"),
            )
            for fmt in info.get("video_formats", ())
        )
        return MediaInfo(
            kind="link",
            title=info.get("title", ""),
            duration_ms=info.get("duration_ms"),
            language=info.get("language"),
            subtitles=subtitles,
            automatic_captions=automatic,
            bitmap_subtitle_tracks=(),
            audio_formats=audio,
            video_formats=video,
            has_audio_track=bool(audio),
        )

    return extract


def fixture_downloader(
    store: FixtureMediaStore,
    progress: Callable[[int, int | None], None] | None = None,
):
    """A downloader that copies one fixture file into the work directory.

    A ``fault://<name>`` URL injects the corresponding download-time error. The
    copy reports the same ``(completed, total)`` shape the real downloader does,
    so the driver exercises the progress event without a network.
    """

    def download(
        url: str,
        work_dir: Path,
        _headers: tuple[tuple[str, str], ...] = (),
        _filesize: int | None = None,
    ) -> Path:
        scheme = url.split(":", 1)[0] if ":" in url else ""
        if scheme == "fault":
            code = _DOWNLOAD_FAULTS.get(url.split("://", 1)[1])
            if code is not None:
                raise MediaError(code, detail=f"download fault {url}")
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail=f"download fault {url}")
        name = url.rsplit("/", 1)[-1]
        data = store.bytes(name)
        work_dir.mkdir(parents=True, exist_ok=True)
        target = work_dir / name
        if progress is not None:
            progress(0, len(data))
        target.write_bytes(data)
        if progress is not None:
            progress(len(data), len(data))
        return target

    return download


def fixture_prober(store: FixtureMediaStore):
    """A local-file prober reading a JSON sidecar named after the file stem."""

    def probe(path: str) -> dict:
        stem = Path(path).stem
        return store.info(stem)

    return probe


def fixture_ffmpeg(store: FixtureMediaStore):
    """An ffmpeg stand-in that materializes a pre-made artifact when available.

    Audio extraction copies ``<stem>.extracted.wav`` and bitmap extraction
    copies ``<stem>.bitmap.png`` when they exist in the fixture directory;
    otherwise it reports a non-zero exit code so the error path is exercised.
    """

    def run(args: tuple, work_dir: Path) -> int:
        media = next((a for a in args if not a.startswith("-") and a != "ffmpeg"), None)
        stem = Path(media).stem if media else None
        work_dir.mkdir(parents=True, exist_ok=True)
        if "-map" in args:
            src = store.root / "media" / f"{stem}.bitmap.png"
            if src.is_file():
                shutil.copy(src, work_dir / "bitmap.png")
                return 0
            return 1
        src = store.root / "media" / f"{stem}.extracted.wav"
        if src.is_file():
            shutil.copy(src, work_dir / "extracted.wav")
            return 0
        return 1

    return run
