"""Real media adapters: missing-tool classification and the public-network gate."""

from __future__ import annotations

import builtins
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
