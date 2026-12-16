"""Real media adapters for the video pipeline (T19).

The fixture seam is a test-only stand-in; these are the product adapters the
worker uses when the engine is not launched with ``--test-fixtures``. Each
adapter is lazy: ``yt_dlp`` is imported only inside the extractor call and
``ffprobe``/``ffmpeg`` are located on first use, so a product engine that never
probes a link never imports the downloader. A missing binary or dependency is a
:class:`DependencyError` (a classified pause), never a fabricated success.

Real sites are ``NOT VERIFIED`` here. The tests exercise the missing-tool
classification, the public-network gate, and the generic extractor against a
loopback server that serves one media file; no live site is fetched.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Callable

from transly_engine.protocol.errors import JobCancelled
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import (
    AUTOMATIC,
    MANUAL,
    MAX_DURATION_MS,
    AudioFormat,
    MediaError,
    MediaInfo,
    SubtitleTrack,
    VideoFormat,
    assert_public_target,
)
from transly_engine.video.worker import (
    AUDIO_TIMEOUT_SECONDS,
    METADATA_TIMEOUT_SECONDS,
    MIN_FREE_SPACE,
    SOCKET_TIMEOUT_SECONDS,
    STALL_TIMEOUT_SECONDS,
    Downloader,
)

__all__ = [
    "DependencyError",
    "real_downloader",
    "real_extractor",
    "real_ffmpeg",
    "real_prober",
    "real_space",
    "stream_video_frames",
]

# Playback has no byte or wall-clock cap. A stalled socket and low disk space
# still stop it (docs/design/18-video-link.md §限速、超时与代理).
# Re-check free space after every 8 MiB written (docs/design/18-video-link.md).
FREE_SPACE_CHECK_STRIDE = 8 * 1024 * 1024

# Bitmap subtitle codecs the graphic branch recognises (PGS/VobSub/DVB).
_BITMAP_CODECS = frozenset({"hdmv_pgs_subtitle", "dvd_subtitle", "dvbsub", "dvb_subtitle"})

# Transparent extractor redirects are followed at most 8 hops (design §yt-dlp).
_MAX_REDIRECT_HOPS = 8


class DependencyError(Exception):
    """A required binary or Python dependency is absent from this engine.

    Distinct from a domain failure: the media may be fine but the runtime that
    would fetch or probe it is not installed, so the caller pauses instead of
    classifying a user-visible ``VL_*`` error.
    """

    def __init__(self, dependency: str) -> None:
        super().__init__(f"video dependency is not installed: {dependency}")
        self.dependency = dependency


# Prefer an engine-local executable in a frozen runtime. Standard desktop
# distributions rely on the host tools, including Finder's reduced PATH.
_HOST_TOOL_DIRS = ("/opt/homebrew/bin", "/usr/local/bin")


def _which(name: str) -> str | None:
    bundled = getattr(sys, "_MEIPASS", None)
    if bundled:
        executable = name + ".exe" if os.name == "nt" else name
        candidate = Path(bundled) / executable
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    found = shutil.which(name)
    if found is not None:
        return found
    for directory in _HOST_TOOL_DIRS:
        candidate = Path(directory) / name
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    return None


def real_space() -> Callable[[Path], int]:
    """Free bytes on the work directory's volume."""

    def space(work_dir: Path) -> int:
        directory = work_dir if work_dir.is_dir() else work_dir.parent
        directory.mkdir(parents=True, exist_ok=True)
        return shutil.disk_usage(directory).free

    return space


def real_ffmpeg() -> Callable[[Sequence[str], Path], int]:
    """Run ``ffmpeg`` as a subprocess, returning its exit code.

    The total run bound is the 45-minute audio budget, not the 60-second stall
    timeout: a long audio extraction must survive minutes of steady progress.
    """

    def run(args: Sequence[str], work_dir: Path) -> int:
        ffmpeg = _which("ffmpeg")
        if ffmpeg is None:
            raise DependencyError("ffmpeg")
        work_dir.mkdir(parents=True, exist_ok=True)
        result = subprocess.run(
            list(args), cwd=work_dir, capture_output=True, timeout=AUDIO_TIMEOUT_SECONDS
        )
        return result.returncode

    return run


def real_prober() -> Callable[[str], Mapping]:
    """Probe one local container with ffprobe into the closed media subset."""

    def probe(path: str) -> Mapping:
        ffprobe = _which("ffprobe")
        if ffprobe is None:
            raise DependencyError("ffprobe")
        try:
            result = subprocess.run(
                [
                    ffprobe,
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-show_streams",
                    "-show_format",
                    "-of",
                    "json",
                    path,
                ],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="container cannot be probed") from error
        if result.returncode != 0:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="container cannot be read")
        try:
            payload = json.loads(result.stdout)
        except json.JSONDecodeError as error:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="probe output is invalid") from error

        streams = payload.get("streams", [])
        duration_s = payload.get("format", {}).get("duration")
        duration_ms = int(float(duration_s) * 1000) if duration_s is not None else None

        text_tracks = []
        bitmap_tracks = []
        has_audio = False
        language = None
        width = None
        height = None
        for stream in streams:
            codec_type = stream.get("codec_type")
            codec = str(stream.get("codec_name") or "")
            index = stream.get("index")
            tags = stream.get("tags", {}) or {}
            track_lang = tags.get("language")
            if codec_type == "video" and width is None:
                width = stream.get("width")
                height = stream.get("height")
            if codec_type == "audio":
                has_audio = True
                if language is None:
                    language = track_lang
            elif codec_type == "subtitle" and isinstance(index, int):
                if codec in _BITMAP_CODECS:
                    bitmap_tracks.append(index)
                else:
                    text_tracks.append(
                        {
                            "language": track_lang or "und",
                            "format": "srt",
                            "index": index,
                        }
                    )

        title = payload.get("format", {}).get("tags", {})
        return {
            "title": title.get("title", "") if isinstance(title, Mapping) else "",
            "duration_ms": duration_ms,
            "language": language,
            "has_audio": has_audio,
            "text_tracks": text_tracks,
            "bitmap_tracks": bitmap_tracks,
            "width": width,
            "height": height,
        }

    return probe


def stream_video_frames(
    args: Sequence[str],
    *,
    frame_size: int,
    timeout: float = AUDIO_TIMEOUT_SECONDS,
) -> Iterator[bytes]:
    """Yield fixed-size raw frames as ``ffmpeg`` decodes a local file.

    Frames are read from the child's stdout one at a time so a long source never
    becomes a multi-gigabyte buffer: the caller hashes and encodes a frame
    before the next read. A missing ffmpeg is a classified dependency, a
    mid-frame end or a non-zero exit is a classified extraction failure, and a
    run over ``timeout`` is a classified timeout; none of them is a short result
    read as success.
    """

    if frame_size <= 0:
        raise ValueError("frame_size must be positive")
    ffmpeg = _which("ffmpeg")
    if ffmpeg is None:
        raise DependencyError("ffmpeg")
    process = subprocess.Popen(
        [ffmpeg, "-nostdin", "-loglevel", "error", "-protocol_whitelist", "file,pipe", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    assert process.stdout is not None
    deadline = time.monotonic() + timeout
    failure: Exception | None = None
    completed = False
    try:
        while True:
            if time.monotonic() > deadline:
                failure = MediaError(VideoLinkError.TIMEOUT, detail="frame sampling timed out")
                break
            chunk = process.stdout.read(frame_size)
            if not chunk:
                completed = True
                break
            if len(chunk) < frame_size:
                failure = MediaError(
                    VideoLinkError.EXTRACTION_FAILED,
                    detail="frame stream ended mid-frame",
                )
                break
            yield chunk
    finally:
        process.stdout.close()
        if process.poll() is None:
            process.kill()
        process.wait()
        if process.stderr is not None:
            process.stderr.close()
    if failure is None and completed and process.returncode != 0:
        failure = MediaError(
            VideoLinkError.EXTRACTION_FAILED, detail="frame sampling failed"
        )
    if failure is not None:
        raise failure


def _host(url: str) -> str | None:
    parts = urllib.parse.urlsplit(url)
    return parts.hostname


def _request_headers(http_headers: tuple[tuple[str, str], ...]) -> dict[str, str]:
    """The extractor's headers over the product's own User-Agent."""

    headers = {"User-Agent": "transly-video/1"}
    headers.update({name: value for name, value in http_headers})
    return headers


def _download_name(url: str) -> str:
    path = urllib.parse.urlsplit(url).path
    return path.rsplit("/", 1)[-1] or "download"


def real_downloader(
    progress: Callable[[int, int | None], None] | None = None,
    *,
    playback: bool = False,
    cancelled: Callable[[], bool] | None = None,
) -> Downloader:
    """Download signed media URLs for one stage.

    A private/loopback target is refused before any request; the socket timeout
    is 20 s, a 60 s stall (no bytes) aborts, and the 128 MiB free-space floor is
    re-checked every 8 MiB. There is no byte cap. ``progress`` receives
    ``(bytes_written, content_length_or_filesize_or_None)`` after every chunk; the caller
    bounds how often that turns into a job event.
    """

    # A DASH probe downloads picture and sound separately. Its progress must
    # keep advancing when the smaller second stream starts.
    offset = 0

    def download(
        url: str,
        work_dir: Path,
        http_headers: tuple[tuple[str, str], ...] = (),
        filesize: int | None = None,
    ) -> Path:
        nonlocal offset
        if cancelled is not None and cancelled():
            raise JobCancelled()
        host = _host(url)
        if host is None:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="download url has no host")
        assert_public_target(host)
        work_dir.mkdir(parents=True, exist_ok=True)
        target = work_dir / _download_name(url)
        # A signed CDN URL is bound to the extractor's headers: bilibili's upos
        # answers 403 without its Referer and browser User-Agent, which the old
        # bare fetch reported as a login wall.
        request = urllib.request.Request(url, headers=_request_headers(http_headers))
        written = 0
        started = time.monotonic()
        last_byte_at = started
        next_space_check = FREE_SPACE_CHECK_STRIDE
        try:
            with urllib.request.urlopen(request, timeout=SOCKET_TIMEOUT_SECONDS) as response:
                total = _content_length(response)
                if total is None and filesize is not None and filesize > 0:
                    total = filesize
                with open(target, "wb") as out:
                    if progress is not None:
                        progress(offset, None if total is None else offset + total)
                    while True:
                        if cancelled is not None and cancelled():
                            raise JobCancelled()
                        # read() waits for the whole buffer even on a slow, moving stream.
                        chunk = response.read1(1024 * 1024)
                        if not chunk:
                            break
                        out.write(chunk)
                        written += len(chunk)
                        if total is not None and written > total:
                            total = None
                        now = time.monotonic()
                        if not playback and now - started > AUDIO_TIMEOUT_SECONDS:
                            raise MediaError(VideoLinkError.TIMEOUT, detail="download wall clock exceeded")
                        if now - last_byte_at > STALL_TIMEOUT_SECONDS:
                            raise MediaError(VideoLinkError.TIMEOUT, detail="download stalled")
                        last_byte_at = now
                        if progress is not None:
                            progress(offset + written, None if total is None else offset + total)
                        if written >= next_space_check:
                            next_space_check += FREE_SPACE_CHECK_STRIDE
                            if shutil.disk_usage(work_dir).free < MIN_FREE_SPACE:
                                raise MediaError(VideoLinkError.DISK_FULL, detail="insufficient free space mid-download")
        except urllib.error.HTTPError as error:
            if error.code in (401, 403):
                raise MediaError(VideoLinkError.LOGIN_REQUIRED, detail="download requires login") from error
            if error.code == 429:
                raise MediaError(VideoLinkError.RATE_LIMITED, detail="download rate limited") from error
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="download failed") from error
        except urllib.error.URLError as error:
            raise MediaError(VideoLinkError.NETWORK, detail="download network error") from error
        except TimeoutError as error:
            raise MediaError(VideoLinkError.TIMEOUT, detail="download timed out") from error
        if written == 0:
            raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="download was empty")
        if playback:
            offset += written
        return target

    return download


def _content_length(response: object) -> int | None:
    """The declared body size, or ``None`` when the server omits or lies about it."""

    headers = getattr(response, "headers", None)
    if headers is None:
        return None
    raw = headers.get("Content-Length")
    try:
        value = int(raw) if raw is not None else 0
    except (TypeError, ValueError):
        return None
    return value if value > 0 else None


# Explicit login/age/membership evidence only. A bare ``age`` substring must
# never match: yt-dlp's own "webpage" text contains it and would misroute a
# 5xx or a timeout into a login wall.
_LOGIN_MARKERS = (
    "sign in",
    "log in",
    "login",
    "members-only",
    "members only",
    "premium",
    "age-restricted",
    "age restricted",
    "age verification",
    "age gate",
)


def _classify_ytdlp(error: BaseException) -> MediaError:
    """Map one locked yt-dlp failure onto a closed ``VL_*`` code.

    Only the closed vocabulary may leave this module; an unknown failure is
    ``VL_EXTRACTION_FAILED`` and never a guessed login/region reason. A login
    verdict requires explicit sign-in/age/membership evidence, so the common
    "webpage"/timeout/5xx network text is never mistaken for an auth wall.
    """

    name = type(error).__name__
    text = str(error).lower()
    if name == "GeoRestrictedError":
        return MediaError(VideoLinkError.REGION_RESTRICTED, detail="region restricted")
    if name == "UnavailableVideoError" or "video unavailable" in text:
        # A known-unavailable video is a deterministic extraction outcome, not
        # a network failure and not a login wall.
        return MediaError(VideoLinkError.EXTRACTION_FAILED, detail="video unavailable")
    if "unsupported url" in text:
        # The request succeeded and the response held nothing playable (a page
        # instead of a media file). Checked before the network markers because
        # yt-dlp reports it as a ``DownloadError`` and quotes the URL, whose
        # own text must never decide the code.
        return MediaError(VideoLinkError.EXTRACTION_FAILED, detail="unsupported url")
    if any(marker in text for marker in _LOGIN_MARKERS):
        return MediaError(VideoLinkError.LOGIN_REQUIRED, detail="login required")
    if "429" in text or "rate limited" in text or "rate-limited" in text or "too many requests" in text:
        return MediaError(VideoLinkError.RATE_LIMITED, detail="rate limited")
    if "timed out" in text or "timeout" in text:
        return MediaError(VideoLinkError.TIMEOUT, detail="extraction timed out")
    if name == "DownloadError" or "network" in text or "http error 5" in text or "connection" in text:
        return MediaError(VideoLinkError.NETWORK, detail="extraction network error")
    return MediaError(VideoLinkError.EXTRACTION_FAILED, detail="extraction failed")


def _http_headers(entry: Mapping) -> tuple[tuple[str, str], ...]:
    """Project one extractor ``http_headers`` map into a stable tuple."""

    raw = entry.get("http_headers")
    if not isinstance(raw, Mapping):
        return ()
    pairs = [
        (str(name), str(value))
        for name, value in raw.items()
        if isinstance(name, str) and isinstance(value, str)
    ]
    return tuple(sorted(pairs, key=lambda pair: pair[0].lower()))


def _subtitle_tracks(raw: Mapping | None, source: str) -> tuple[SubtitleTrack, ...]:
    """Project one extractor subtitle map ``{lang: [{ext, url}, ...]}``.

    yt-dlp stores the language as the dict key and the container format in each
    entry's ``ext``; there is no ``language`` or ``formats`` field on the entry.
    """

    tracks: list[SubtitleTrack] = []
    for language, entries in (raw or {}).items():
        if not isinstance(entries, list):
            continue
        formats: list[str] = []
        url: str | None = None
        headers: tuple[tuple[str, str], ...] = ()
        for entry in entries:
            if not isinstance(entry, Mapping):
                continue
            ext = entry.get("ext")
            if isinstance(ext, str) and ext and ext not in formats:
                formats.append(ext)
            if url is None and isinstance(entry.get("url"), str):
                url = entry["url"]
                headers = _http_headers(entry)
        if not formats:
            continue
        tracks.append(
            SubtitleTrack(
                language=str(language),
                source=source,
                formats=tuple(formats),
                url=url,
                http_headers=headers,
            )
        )
    return tuple(tracks)


_VIDEO_CONTAINERS = frozenset(
    {"mp4", "m4v", "mov", "webm", "mkv", "avi", "flv", "wmv", "mpg", "mpeg", "3gp", "ts"}
)


def _names_a_video(value: str) -> bool:
    lower = value.lower()
    return any(lower.endswith(f".{extension}") for extension in _VIDEO_CONTAINERS)


def _url_names_a_video(url: str) -> bool:
    """Whether a URL's path or a query value ends in a video container.

    A direct-media link is usually the path (`/clips/a.mp4`), but a CDN can
    front it with a script and put the file name in a parameter
    (`/remote_control.php?file=a.mp4&acctoken=…`).
    """

    parts = urllib.parse.urlsplit(url)
    if _names_a_video(parts.path):
        return True
    return any(_names_a_video(value) for _, value in urllib.parse.parse_qsl(parts.query))


def _generic_video(fmt: Mapping) -> bool:
    """Whether a format yt-dlp left codec-less is a direct media picture.

    The generic extractor answers a direct body with `format_id: "fmp4"`,
    `audio_ext: "none"` and no dimensions or codecs, even when the file carries
    both a picture and audio. Without this promotion the worker classifies the
    file as audio-only: the result player has no picture, and the ASR stage
    downloads the same bytes again.
    """

    if fmt.get("vcodec") not in (None, "none"):
        return False
    if fmt.get("audio_ext") not in (None, "none", ""):
        return False
    if fmt.get("format_id") == "fmp4":
        return True
    if str(fmt.get("ext") or "").lower() in _VIDEO_CONTAINERS:
        return True
    return _url_names_a_video(str(fmt.get("url") or ""))


def _info_from_dict(info: Mapping) -> MediaInfo:
    """Project a closed subset of one extractor ``info_dict`` into a MediaInfo."""

    subtitles = _subtitle_tracks(info.get("subtitles"), MANUAL)
    automatic = _subtitle_tracks(info.get("automatic_captions"), AUTOMATIC)
    formats = [
        fmt
        for fmt in (info.get("formats") or [])
        if isinstance(fmt, Mapping) and fmt.get("url")
    ]
    audio = tuple(
        AudioFormat(
            url=str(fmt["url"]),
            abr=int(fmt["abr"]) if fmt.get("abr") is not None else None,
            filesize=int(fmt["filesize"]) if fmt.get("filesize") is not None else None,
            http_headers=_http_headers(fmt),
        )
        for fmt in formats
        if fmt.get("vcodec") in (None, "none")
    )
    video = tuple(
        VideoFormat(
            url=str(fmt["url"]),
            width=int(fmt["width"]) if fmt.get("width") is not None else None,
            height=int(fmt["height"]) if fmt.get("height") is not None else None,
            filesize=int(fmt["filesize"]) if fmt.get("filesize") is not None else None,
            vcodec=str(fmt.get("vcodec") or ""),
            # A generic direct-media body carries its audio too, but yt-dlp
            # leaves every codec field empty. Mark it unknown so the playback
            # download muxes the one file instead of fetching it again as a
            # separate audio track.
            acodec="unknown" if _generic_video(fmt) else str(fmt.get("acodec") or ""),
            ext=str(fmt.get("ext") or ""),
            tbr=float(fmt["tbr"]) if fmt.get("tbr") is not None else None,
            http_headers=_http_headers(fmt),
        )
        for fmt in formats
        if fmt.get("vcodec") not in (None, "none") or _generic_video(fmt)
    )
    duration_ms = None
    if info.get("duration") is not None:
        duration_ms = int(float(info["duration"]) * 1000)
    return MediaInfo(
        kind="link",
        title=str(info.get("title") or ""),
        duration_ms=duration_ms,
        language=info.get("language"),
        subtitles=subtitles,
        automatic_captions=automatic,
        bitmap_subtitle_tracks=(),
        audio_formats=audio,
        video_formats=video,
        has_audio_track=bool(audio),
    )


def real_extractor() -> Callable[[str, str], MediaInfo]:
    """Extract one link with the locked, pinned yt-dlp into a MediaInfo."""

    def extract(url: str, browser: str) -> MediaInfo:
        try:
            from yt_dlp import YoutubeDL
            from yt_dlp.utils import DownloadError
        except ImportError as error:  # pragma: no cover - exercised via monkeypatch
            raise DependencyError("yt-dlp") from error

        options: dict[str, object] = {
            "noplaylist": True,
            "extract_flat": False,
            "ignoreerrors": False,
            "retries": 2,
            "fragment_retries": 2,
            "extractor_retries": 1,
            "file_access_retries": 0,
            "retry_sleep_functions": {
                "http": lambda n: min(2**n, 8),
                "fragment": lambda n: min(2**n, 8),
                "extractor": lambda n: min(2**n, 8),
            },
            "ratelimit": 2 * 1024 * 1024,
            "sleep_interval_requests": 1,
            "sleep_interval": 1,
            "max_sleep_interval": 3,
            "socket_timeout": SOCKET_TIMEOUT_SECONDS,
            "http_chunk_size": 5 * 1024 * 1024,
            "concurrent_fragment_downloads": 1,
            "continuedl": False,
            "nopart": False,
            "cachedir": False,
            "cookiefile": None,
            "writeinfojson": False,
            "writethumbnail": False,
            "writedescription": False,
            "getcomments": False,
            "verbose": False,
            "debug_printtraffic": False,
            "dump_intermediate_pages": False,
            "write_pages": False,
            "quiet": True,
            "no_warnings": True,
            "geo_bypass": False,
            "hls_prefer_native": True,
            "enable_file_urls": False,
            "allow_unplayable_formats": False,
            "skip_download": True,
            "writesubtitles": False,
            "writeautomaticsub": False,
        }
        if browser != "none":
            options["cookiesfrombrowser"] = (browser, None, None, None)

        assert_public_target(_host(url) or url)
        started = time.monotonic()
        try:
            with YoutubeDL(options) as ydl:
                current_url, ie_key = url, None
                info: Mapping | None = None
                for _hop in range(_MAX_REDIRECT_HOPS):
                    if time.monotonic() - started > METADATA_TIMEOUT_SECONDS:
                        raise MediaError(VideoLinkError.TIMEOUT, detail="metadata extraction timed out")
                    info = ydl.extract_info(current_url, download=False, ie_key=ie_key)
                    kind = info.get("_type", "video") if isinstance(info, Mapping) else "video"
                    if kind in ("playlist", "multi_video") or (isinstance(info, Mapping) and "entries" in info):
                        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="collection")
                    if kind in ("url", "url_transparent") and isinstance(info, Mapping):
                        current_url = info.get("url") or current_url
                        ie_key = info.get("ie_key")
                        assert_public_target(_host(current_url) or current_url)
                        continue
                    if kind != "video":
                        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="unsupported media kind")
                    break
                else:
                    raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="too many redirects")
                if not isinstance(info, Mapping):
                    raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="no media resolved")
                if info.get("is_live") or info.get("live_status") in ("is_live", "is_upcoming"):
                    raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="live media")
                result = _info_from_dict(info)
                if result.duration_ms is not None and result.duration_ms > MAX_DURATION_MS:
                    raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="media exceeds 4 hours")
                return result
        except MediaError:
            raise
        except DownloadError as error:
            raise _classify_ytdlp(error) from error
        except BaseException as error:  # noqa: BLE001 - classify, never leak
            raise _classify_ytdlp(error) from error

    return extract
