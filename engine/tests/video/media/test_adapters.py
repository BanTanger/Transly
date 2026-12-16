"""Real media adapters: missing-tool classification and the public-network gate."""

from __future__ import annotations

import builtins
import http.server
import threading
from pathlib import Path

import pytest

from transly_engine.video import adapters
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import MediaError
from transly_engine.video.worker import (
    AUDIO_TIMEOUT_SECONDS,
    RATE_LIMIT_COOLDOWN_SECONDS,
    SOCKET_TIMEOUT_SECONDS,
)


def test_rate_limit_cooldown_is_sixty_seconds():
    assert RATE_LIMIT_COOLDOWN_SECONDS == 60


def test_socket_timeout_is_twenty_seconds():
    assert SOCKET_TIMEOUT_SECONDS == 20


def test_real_prober_missing_ffprobe_raises_dependency_error(monkeypatch):
    monkeypatch.setattr(adapters, "_which", lambda _name: None)
    with pytest.raises(adapters.DependencyError) as exc:
        adapters.real_prober()("local.mp4")
    assert exc.value.dependency == "ffprobe"


def test_real_ffmpeg_missing_ffmpeg_raises_dependency_error(monkeypatch, tmp_path):
    monkeypatch.setattr(adapters, "_which", lambda _name: None)
    with pytest.raises(adapters.DependencyError) as exc:
        adapters.real_ffmpeg()(("ffmpeg", "-i", "x.mp4"), tmp_path)
    assert exc.value.dependency == "ffmpeg"


def test_real_extractor_missing_ytdlp_raises_dependency_error(monkeypatch):
    real_import = builtins.__import__

    def fail_ytdlp(name, *args, **kwargs):
        if name == "yt_dlp" or name.startswith("yt_dlp."):
            raise ImportError("no yt-dlp")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", fail_ytdlp)
    with pytest.raises(adapters.DependencyError) as exc:
        adapters.real_extractor()("https://example.com/watch?v=1", "none")
    assert exc.value.dependency == "yt-dlp"


def _serve_one_response(content_type: str, body: bytes) -> http.server.ThreadingHTTPServer:
    """Start a loopback server that answers every path with one response.

    The reported link is a CDN script path whose media name lives in a query
    parameter, so the extractor must see a real HTTP response, not a URL guess.
    """

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Accept-Ranges", "bytes")
            self.end_headers()
            self.wfile.write(body)

        def do_HEAD(self):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()

        def log_message(self, *_args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def _direct_link(server) -> str:
    host, port = server.server_address[:2]
    return f"http://{host}:{port}/remote_control.php?file=movie.mp4&acctoken=secret-token"


def test_real_extractor_resolves_the_file_named_by_a_query_parameter(monkeypatch):
    """A CDN script path whose `file` value names the mp4 resolves as one media.

    `remote_control.php?file=<name>.mp4&acctoken=<token>` has no media
    extension in its path; only the response says what it is. The signed query
    must reach the format URL, because dropping it makes the link 403.
    """

    server = _serve_one_response("video/mp4", b"\x00\x00\x00\x18ftypmp42" + b"\x00" * 512)
    # The fixture server is loopback by construction. The gate itself is
    # covered by `test_real_downloader_rejects_private_target`.
    monkeypatch.setattr(adapters, "assert_public_target", lambda _host, **_kwargs: None)
    try:
        url = _direct_link(server)
        info = adapters.real_extractor()(url, "none")
    finally:
        server.shutdown()
        server.server_close()

    assert info.kind == "link"
    urls = [fmt.url for fmt in info.audio_formats] + [fmt.url for fmt in info.video_formats]
    # A generic direct body is both the picture and the audio source, so the
    # one resolved URL appears in both projections.
    assert set(urls) == {url}


def test_real_extractor_classifies_a_media_shaped_link_that_returns_html(monkeypatch):
    """A `.mp4` query name on an HTML response is a classified failure, not a crash."""

    server = _serve_one_response(
        "text/html; charset=utf-8", b"<html><body><p>not media</p></body></html>"
    )
    monkeypatch.setattr(adapters, "assert_public_target", lambda _host, **_kwargs: None)
    try:
        with pytest.raises(MediaError) as exc:
            adapters.real_extractor()(_direct_link(server), "none")
    finally:
        server.shutdown()
        server.server_close()

    assert exc.value.code is VideoLinkError.EXTRACTION_FAILED


def test_real_downloader_rejects_private_target(tmp_path):
    with pytest.raises(MediaError) as exc:
        adapters.real_downloader()("http://10.0.0.1/media.m4a", tmp_path)
    assert exc.value.code is VideoLinkError.NETWORK


def test_real_space_reports_available_bytes(tmp_path):
    available = adapters.real_space()(tmp_path)
    assert available > 0


def test_classify_ytdlp_geo_restricted_is_region_locked():
    from yt_dlp.utils import GeoRestrictedError

    classified = adapters._classify_ytdlp(GeoRestrictedError("not available in your region"))
    assert classified.code is VideoLinkError.REGION_RESTRICTED


def test_classify_ytdlp_unknown_is_extraction_failed():
    classified = adapters._classify_ytdlp(RuntimeError("something else broke"))
    assert classified.code is VideoLinkError.EXTRACTION_FAILED


def test_classify_ytdlp_mapping_matrix():
    from yt_dlp.utils import DownloadError, GeoRestrictedError, UnavailableVideoError

    cases = [
        # (error, expected code)
        (GeoRestrictedError("not available in your region"), VideoLinkError.REGION_RESTRICTED),
        (UnavailableVideoError("this video is private"), VideoLinkError.EXTRACTION_FAILED),
        (DownloadError("Video unavailable"), VideoLinkError.EXTRACTION_FAILED),
        (DownloadError("Sign in to confirm you're not a bot"), VideoLinkError.LOGIN_REQUIRED),
        (DownloadError("Join this channel to get access to members-only content"), VideoLinkError.LOGIN_REQUIRED),
        (DownloadError("This video is age-restricted"), VideoLinkError.LOGIN_REQUIRED),
        (DownloadError("HTTP Error 429: Too Many Requests"), VideoLinkError.RATE_LIMITED),
        (DownloadError("The download rate limited the request"), VideoLinkError.RATE_LIMITED),
        (DownloadError("read timed out"), VideoLinkError.TIMEOUT),
        (DownloadError("socket timeout"), VideoLinkError.TIMEOUT),
        # A page where a media file was expected: the request worked, so it is
        # a deterministic extraction failure, not a network fault, even though
        # yt-dlp wraps it as a DownloadError and quotes the URL.
        (
            DownloadError("ERROR: Unsupported URL: https://cdn.test/login/page.html"),
            VideoLinkError.EXTRACTION_FAILED,
        ),
        # A 5xx/503 network error mentions "webpage" (which contains "age") and
        # must never be classified as a login wall.
        (DownloadError("ERROR: Unable to download webpage: HTTP Error 503: Service Unavailable"), VideoLinkError.NETWORK),
        (DownloadError("connection refused"), VideoLinkError.NETWORK),
        (RuntimeError("something else broke"), VideoLinkError.EXTRACTION_FAILED),
    ]
    for error, expected in cases:
        classified = adapters._classify_ytdlp(error)
        assert classified.code is expected, f"{error!r} classified {classified.code!r}, expected {expected!r}"


def test_real_ffmpeg_uses_the_audio_budget_as_the_total_run_bound(monkeypatch, tmp_path):
    captured = {}

    def fake_run(args, cwd, capture_output, timeout):
        captured["timeout"] = timeout
        return adapters.subprocess.CompletedProcess(args, 0)

    monkeypatch.setattr(adapters.subprocess, "run", fake_run)
    monkeypatch.setattr(adapters, "_which", lambda _name: "/usr/bin/ffmpeg")
    adapters.real_ffmpeg()(("ffmpeg", "-i", "long.mp4"), tmp_path)
    assert captured["timeout"] == AUDIO_TIMEOUT_SECONDS


def test_info_from_dict_projects_the_real_subtitle_shape():
    from transly_engine.video.resolve import MANUAL

    info = {
        "title": "One video",
        "duration": 61.5,
        "language": "en",
        "subtitles": {
            "zh-Hans": [{"ext": "vtt", "url": "https://cdn/zh.vtt"}],
            "en": [
                {"ext": "json3", "url": "https://cdn/en.json3"},
                {"ext": "vtt", "url": "https://cdn/en.vtt"},
            ],
        },
        "automatic_captions": {
            "en": [{"ext": "srv3", "url": "https://cdn/en.srv3"}],
        },
        "formats": [
            {"url": "https://cdn/audio.m4a", "abr": 128, "vcodec": "none"},
            {"url": "https://cdn/video.mp4", "abr": 128, "vcodec": "avc1"},
        ],
    }

    media = adapters._info_from_dict(info)
    assert media.duration_ms == 61_500
    assert media.language == "en"

    manual = {track.language: track for track in media.subtitles}
    assert set(manual) == {"zh-Hans", "en"}
    assert manual["en"].source == MANUAL
    assert manual["en"].formats == ("json3", "vtt")
    assert manual["en"].url == "https://cdn/en.json3"

    auto = {track.language: track for track in media.automatic_captions}
    assert auto["en"].formats == ("srv3",)

    assert len(media.audio_formats) == 1
    assert media.audio_formats[0].url == "https://cdn/audio.m4a"
    assert media.has_audio_track is True


def test_generic_direct_media_is_a_combined_picture():
    # yt-dlp's generic extractor answers a direct `/remote_control.php?file=….mp4`
    # with `format_id: fmp4`, no codecs and `audio_ext: none`. The file is a
    # picture with audio, not an audio-only track: keep it playable and let the
    # ASR stage reuse those bytes.
    info = adapters._info_from_dict(
        {
            "title": "remote_control",
            "formats": [
                {
                    "format_id": "fmp4",
                    "url": "https://cdn.test/remote_control.php?file=a.mp4&acctoken=x",
                    "ext": "php",
                    "vcodec": None,
                    "acodec": None,
                    "audio_ext": "none",
                    "video_ext": "php",
                }
            ],
        }
    )
    assert len(info.video_formats) == 1
    assert info.video_formats[0].acodec == "unknown"
    assert info.has_audio_track is True


def test_a_direct_audio_only_link_is_not_a_picture():
    info = adapters._info_from_dict(
        {
            "title": "audio",
            "formats": [
                {
                    "format_id": "mp3",
                    "url": "https://cdn.test/interview.mp3",
                    "ext": "mp3",
                    "vcodec": None,
                    "acodec": None,
                    "audio_ext": "mp3",
                }
            ],
        }
    )
    assert info.video_formats == ()


def test_extractor_headers_ride_on_the_audio_format():
    # A signed CDN URL is unusable without the extractor's Referer and
    # User-Agent; the projection must carry them through to the downloader.
    info = adapters._info_from_dict(
        {
            "title": "t",
            "language": None,
            "formats": [
                {
                    "url": "https://cdn.test/a.m4a",
                    "vcodec": "none",
                    "abr": 64,
                    "http_headers": {"Referer": "https://site.test/v/1", "User-Agent": "UA"},
                }
            ],
        }
    )
    assert info.audio_formats[0].http_headers == (
        ("Referer", "https://site.test/v/1"),
        ("User-Agent", "UA"),
    )


def test_subtitle_track_keeps_its_download_headers():
    info = adapters._info_from_dict(
        {
            "title": "t",
            "subtitles": {
                "ja": [
                    {
                        "ext": "vtt",
                        "url": "https://cdn.test/a.vtt",
                        "http_headers": {"Referer": "https://site.test/v/1"},
                    }
                ]
            },
            "formats": [],
        }
    )
    assert info.subtitles[0].http_headers == (("Referer", "https://site.test/v/1"),)


def test_request_headers_override_the_product_user_agent():
    headers = adapters._request_headers((("Referer", "https://site.test/v/1"), ("User-Agent", "UA")))
    assert headers == {"User-Agent": "UA", "Referer": "https://site.test/v/1"}


def test_real_downloader_reports_content_length_and_final_byte_count(monkeypatch, tmp_path):
    body = b"x" * (2 * 1024 * 1024 + 4096)
    server = _serve_one_response("video/mp4", body)
    monkeypatch.setattr(adapters, "assert_public_target", lambda _host, **_kwargs: None)
    seen: list[tuple[int, int | None]] = []
    try:
        url = _direct_link(server)
        path = adapters.real_downloader(lambda completed, total: seen.append((completed, total)))(
            url, tmp_path, filesize=1
        )
    finally:
        server.shutdown()
        server.server_close()

    assert path.read_bytes() == body
    assert seen[0] == (0, len(body))
    assert seen[-1] == (len(body), len(body))
    assert [completed for completed, _total in seen] == sorted(completed for completed, _total in seen)


@pytest.mark.parametrize("filesize", [None, 0, 4096])
def test_real_downloader_without_content_length(monkeypatch, tmp_path, filesize):
    body = b"y" * 4096

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.0"

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "video/mp4")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    monkeypatch.setattr(adapters, "assert_public_target", lambda _host, **_kwargs: None)
    seen: list[tuple[int, int | None]] = []
    try:
        host, port = server.server_address[:2]
        path = adapters.real_downloader(lambda completed, total: seen.append((completed, total)))(
            f"http://{host}:{port}/movie.mp4", tmp_path, filesize=filesize
        )
    finally:
        server.shutdown()
        server.server_close()

    assert path.read_bytes() == body
    assert seen, "the downloader never reported progress"
    assert all(total == (filesize or None) for _completed, total in seen)
    assert seen[-1][0] == len(body)


def test_playback_waits_for_bytes_not_a_wall_clock(monkeypatch, tmp_path):
    from contextlib import nullcontext
    from types import SimpleNamespace

    now = 0
    gap = 30
    chunks = 100

    def read_chunk(_size):
        nonlocal now, chunks
        now += gap
        chunks -= 1
        return b"x" if chunks >= 0 else b""

    monkeypatch.setattr(adapters, "time", SimpleNamespace(monotonic=lambda: now))
    monkeypatch.setattr(adapters, "assert_public_target", lambda _host: None)
    response = SimpleNamespace(read1=read_chunk)
    monkeypatch.setattr(adapters.urllib.request, "urlopen", lambda *a, **kw: nullcontext(response))
    seen = []
    download = adapters.real_downloader(lambda count, total: seen.append(count), playback=True)
    picture = download("https://fixture.test/movie.mp4", tmp_path)
    assert picture.read_bytes() == b"x" * 100
    assert now > AUDIO_TIMEOUT_SECONDS
    chunks = 2
    download("https://fixture.test/track.m4a", tmp_path)
    assert seen[-1] == 102  # DASH audio continues the probe's byte count.

    gap = 61
    chunks = 1
    with pytest.raises(MediaError) as error:
        download("https://fixture.test/stalled.mp4", tmp_path)
    assert error.value.code is VideoLinkError.TIMEOUT
