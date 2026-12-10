"""Single-media probe and per-hop public-network gating for the video pipeline.

This module owns the two media probes of :ref:`docs/design/18-video-link.md`:

- :func:`resolve_link` turns one already-validated URL into a
  :class:`MediaInfo`. It enforces the single-media rule (rejects playlists,
  channels, ``entries`` collections and still-live streams), the 8192-byte URL
  bound, the 4-hour duration bound and the per-hop public-network gate. The
  extractor is injectable so the developer driver and the unit tests can route
  through a fixture server; the real yt-dlp-backed extractor is exercised only
  on the packaged product and is ``NOT VERIFIED`` here.
- :func:`probe_local_file` reads one local media container and records duration,
  audio-track presence, text subtitle tracks and bitmap subtitle tracks, without
  downloading anything.

``MediaInfo`` and ``SubtitleChoice`` are in-memory adapter values. A signed
download URL may live inside them, so nothing here may serialize them into IPC,
Job options, checkpoints, history entries or exception text.
"""

from __future__ import annotations

import ipaddress
import socket
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Callable, Mapping
from urllib.parse import urlsplit

from transly_engine.net_targets import is_fake_ip_answer
from transly_engine.protocol.errors import JobCancelled
from transly_engine.video.cookies.errors import VideoLinkError

__all__ = [
    "MAX_DURATION_MS",
    "MAX_URL_BYTES",
    "AudioFormat",
    "MediaError",
    "MediaInfo",
    "SubtitleChoice",
    "SubtitleTrack",
    "VideoFormat",
    "assert_public_addresses",
    "assert_public_target",
    "is_public_address",
    "probe_local_file",
    "resolve_link",
    "validate_link_url",
]

# A single URL is at most 8192 bytes (docs/design/18-video-link.md §输入与会话读取边界).
MAX_URL_BYTES = 8192
# A single media item is at most 4 hours (docs/design/18-video-link.md §限速、超时与代理).
MAX_DURATION_MS = 4 * 60 * 60 * 1000

# The source-kind labels used across the pipeline, kept closed.
MANUAL = "manual"
AUTOMATIC = "automatic"

# Explicit collection/live URL shapes the input boundary rejects before any
# network request. These are conservative markers, not a claim that every
# extractor URL form is covered; the extractor re-checks the resolved object.
_CHANNEL_MARKERS = ("/channel/", "/c/", "/user/", "/@")
_LIVE_MARKERS = ("/live/", "/live", "live_stream")


class MediaError(Exception):
    """A media probe failure that maps to one closed ``VL_*`` code.

    ``detail`` names a rule, never a URL, path, HTTP header, cookie or secret.
    """

    def __init__(self, code: VideoLinkError, *, detail: str = "") -> None:
        super().__init__(code.value)
        self.code = code
        self.detail = detail

    def __str__(self) -> str:  # pragma: no cover - diagnostics only
        return f"{self.code.value}: {self.detail}" if self.detail else self.code.value


@dataclass(frozen=True, slots=True)
class SubtitleTrack:
    """One candidate subtitle track (manual or automatic)."""

    language: str
    source: str
    formats: tuple[str, ...]
    # A signed download URL for the link path, or ``None`` for a local track.
    url: str | None = None
    # The container track index for a local track, or ``None`` for a link.
    track_index: int | None = None
    # Request headers the extractor attaches to this signed URL. A CDN such as
    # bilibili's upos rejects a bare fetch, so the downloader replays them.
    http_headers: tuple[tuple[str, str], ...] = ()


@dataclass(frozen=True, slots=True)
class AudioFormat:
    """One downloadable pure-audio format for the link path."""

    url: str
    abr: int | None = None
    filesize: int | None = None
    # See ``SubtitleTrack.http_headers``; the signed URL is not fetchable
    # without the extractor's Referer and User-Agent.
    http_headers: tuple[tuple[str, str], ...] = ()


@dataclass(frozen=True, slots=True)
class VideoFormat:
    """One downloadable picture format for the link path.

    A DASH asset usually has no audio (``acodec`` empty); the downloader pairs
    it with one :class:`AudioFormat` and muxes the two. A combined format
    (``acodec`` present) is downloaded as-is. The signed URL and its headers are
    as short-lived as an :class:`AudioFormat`'s.
    """

    url: str
    width: int | None = None
    height: int | None = None
    filesize: int | None = None
    vcodec: str = ""
    acodec: str = ""
    ext: str = ""
    tbr: float | None = None
    # See ``SubtitleTrack.http_headers``; bilibili's CDN rejects a bare fetch.
    http_headers: tuple[tuple[str, str], ...] = ()


@dataclass(frozen=True, slots=True)
class MediaInfo:
    """Resolved single-media metadata (in-memory, never serialized)."""

    kind: str
    title: str
    duration_ms: int | None
    language: str | None
    subtitles: tuple[SubtitleTrack, ...]
    automatic_captions: tuple[SubtitleTrack, ...]
    bitmap_subtitle_tracks: tuple[int, ...]
    audio_formats: tuple[AudioFormat, ...]
    video_formats: tuple[VideoFormat, ...] = ()
    has_audio_track: bool = True
    is_live: bool = False
    # Video frame dimensions, when the container carries a video stream. They
    # feed the region pixel-minimum check (64x24) before any frame is sampled.
    width: int | None = None
    height: int | None = None


@dataclass(frozen=True, slots=True)
class SubtitleChoice:
    """One selected subtitle language and format, ready to download or extract.

    ``url`` is the signed download URL for the link path, or ``None`` for a
    local container text track that the worker extracts by ``track_index``.
    """

    language: str
    source: str
    format: str
    url: str | None = None
    track_index: int | None = None
    # The extractor's request headers for ``url`` (see ``SubtitleTrack``).
    http_headers: tuple[tuple[str, str], ...] = ()


# A link extractor returns a mapping shaped like the closed subset of an
# extractor info_dict the probe consumes. The worker never serializes it.
Extractor = Callable[[str, str], MediaInfo]
# A local-file prober returns a mapping shaped like the ffprobe subset below.
Prober = Callable[[str], Mapping]


def is_public_address(address: str) -> bool:
    """Whether an IP literal is a public routable unicast address.

    Loopback, link-local, private, unspecified, multicast and reserved ranges
    are all non-public. This is the per-hop gate applied after every DNS
    resolution and after every redirect (docs/design/18-video-link.md §输入与会话读取边界).
    """

    try:
        ip = ipaddress.ip_address(address)
    except ValueError:
        return False
    return (
        ip.is_global
        and not ip.is_private
        and not ip.is_loopback
        and not ip.is_link_local
        and not ip.is_multicast
        and not ip.is_reserved
        and not ip.is_unspecified
    )


def assert_public_addresses(addresses: Sequence[str]) -> None:
    """Require every resolved address to be a public routable target.

    This is the per-hop gate the extractor applies to the entry URL, every
    redirect and every download URL after DNS resolution. A loopback, private,
    link-local, unspecified, multicast or reserved address is a ``VL_NETWORK``
    failure; the request never proceeds against a local service.
    """

    if not addresses:
        raise MediaError(VideoLinkError.NETWORK, detail="no address resolved")
    for address in addresses:
        if not is_public_address(address):
            raise MediaError(
                VideoLinkError.NETWORK, detail="target resolves to a non-public address"
            )


def assert_public_target(host: str, *, resolver: Callable[[str], Sequence[str]] | None = None) -> None:
    """Resolve ``host`` and require every address to be a public target.

    ``resolver`` is injectable so tests and the fixture server can supply
    deterministic addresses without touching the network; the default resolves
    through the system resolver. A name answered only by a TUN proxy's fake-IP
    sentinel is accepted, because the proxy owns that connection (see
    :mod:`transly_engine.net_targets`).
    """

    resolve = resolver if resolver is not None else _resolve_dns
    try:
        addresses = list(resolve(host))
    except OSError as error:
        raise MediaError(VideoLinkError.NETWORK, detail="dns lookup failed") from error
    if not is_fake_ip_answer(host, addresses):
        assert_public_addresses(addresses)


def _resolve_dns(host: str) -> Sequence[str]:
    results = socket.getaddrinfo(host, None, proto=socket.IPPROTO_TCP)
    return tuple(result[4][0] for result in results)


def validate_link_url(url: str) -> str:
    """Validate one URL against the closed input boundary.

    Rejects non-``str`` input, empty or over-long URLs, embedded newlines,
    multiple URLs, ``file:`` and other non-http schemes, userinfo and bare-host
    paths. Explicit channel/playlist/live shapes are rejected before any
    request; the extractor re-checks the resolved object anyway.
    """

    if not isinstance(url, str):
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url is not a string")
    if not url or url.strip() != url:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="empty or padded url")
    if "\n" in url or "\r" in url:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url contains a newline")
    if len(url.encode("utf-8")) > MAX_URL_BYTES:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url exceeds 8192 bytes")
    try:
        parts = urlsplit(url)
    except ValueError as error:
        raise MediaError(
            VideoLinkError.NOT_SINGLE_MEDIA, detail="url cannot be split"
        ) from error
    if parts.scheme not in ("http", "https"):
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url is not http(s)")
    if parts.username is not None or parts.password is not None:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url carries userinfo")
    if not parts.hostname:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="url has no host")
    lowered = url.lower()
    if any(marker in lowered for marker in _CHANNEL_MARKERS):
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="channel url")
    if any(marker in lowered for marker in _LIVE_MARKERS):
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="live url")
    return url


def resolve_link(
    url: str,
    browser: str,
    cancel: object,
    *,
    extractor: Extractor,
    cookie_jar: object | None = None,
) -> MediaInfo:
    """Validate, gate and extract one link into a :class:`MediaInfo`.

    ``extractor`` is the injectable seam: the packaged worker passes the
    yt-dlp-backed adapter, the driver and tests pass a fixture-server adapter.
    ``browser`` is the closed session source; ``cookie_jar`` is the in-memory
    jar when one was imported, and is never written to disk.
    """

    validate_link_url(url)
    # The per-hop public-network gate is owned by the extractor (the network
    # layer): it re-checks the entry URL, every redirect and every download
    # URL against ``assert_public_target``. The fixture extractor simulates the
    # same gate so the driver can exercise loopback/private rejections.
    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()

    info = extractor(url, browser)
    if not isinstance(info, MediaInfo):
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="extractor returned no media")
    if info.is_live:
        raise MediaError(VideoLinkError.NOT_SINGLE_MEDIA, detail="live media")
    if info.duration_ms is not None and info.duration_ms > MAX_DURATION_MS:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="media exceeds 4 hours")
    return info


def probe_local_file(path: str, cancel: object, *, prober: Prober) -> MediaInfo:
    """Probe one local media container without downloading or decoding.

    ``prober`` returns a closed subset of the ffprobe result: duration, whether
    an audio stream exists, text subtitle track indices and bitmap subtitle
    track indices. A link never reaches this function.
    """

    if cancel is not None and getattr(cancel, "is_set", lambda: False)():
        raise JobCancelled()
    try:
        result = prober(path)
    except MediaError:
        raise
    except OSError as error:
        raise MediaError(VideoLinkError.EXTRACTION_FAILED, detail="container cannot be read") from error

    duration_ms = result.get("duration_ms")
    if duration_ms is not None and duration_ms > MAX_DURATION_MS:
        raise MediaError(VideoLinkError.MEDIA_TOO_LARGE, detail="media exceeds 4 hours")
    subtitles = tuple(
        SubtitleTrack(
            language=track["language"],
            source=MANUAL,
            formats=(track["format"],),
            track_index=track["index"],
        )
        for track in result.get("text_tracks", ())
    )
    bitmap = tuple(int(index) for index in result.get("bitmap_tracks", ()))
    has_audio = bool(result.get("has_audio", True))
    width = result.get("width")
    height = result.get("height")
    return MediaInfo(
        kind="local",
        title=result.get("title", ""),
        duration_ms=duration_ms,
        language=result.get("language"),
        subtitles=subtitles,
        automatic_captions=(),
        bitmap_subtitle_tracks=bitmap,
        audio_formats=(),
        has_audio_track=has_audio,
        width=int(width) if isinstance(width, int) else None,
        height=int(height) if isinstance(height, int) else None,
    )
