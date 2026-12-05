"""Real media adapters: missing-tool classification and the public-network gate."""

from __future__ import annotations

import builtins
from pathlib import Path

import pytest

from transly_engine.video import adapters
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import MediaError
from transly_engine.video.worker import RATE_LIMIT_COOLDOWN_SECONDS, SOCKET_TIMEOUT_SECONDS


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
