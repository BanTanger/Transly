"""Single-media probe and public-network gate behavior (resolve.py)."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.protocol.errors import JobCancelled
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video import fixtures
from transly_engine.video.resolve import (
    MAX_DURATION_MS,
    MediaError,
    MediaInfo,
    assert_public_addresses,
    assert_public_target,
    is_public_address,
    probe_local_file,
    resolve_link,
    validate_link_url,
)

FIXTURE_ROOT = Path(__file__).resolve().parents[4] / "tests" / "fixtures" / "video"


class _Cancel:
    def __init__(self) -> None:
        self.flag = False

    def is_set(self) -> bool:
        return self.flag


def _extractor(store):
    return fixtures.fixture_extractor(store)


def test_is_public_address_rejects_non_public_ranges():
    for address in ("127.0.0.1", "10.0.0.1", "192.168.1.1", "169.254.1.1",
                    "172.16.0.1", "0.0.0.0", "224.0.0.1", "::1", "fe80::1", "fc00::1"):
        assert not is_public_address(address), address


def test_is_public_address_accepts_public_literals():
    for address in ("8.8.8.8", "1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"):
        assert is_public_address(address), address


def test_assert_public_addresses_rejects_any_private():
    with pytest.raises(MediaError) as exc:
        assert_public_addresses(["93.184.216.34", "10.0.0.1"])
    assert exc.value.code is VideoLinkError.NETWORK


def test_assert_public_target_uses_injectable_resolver():
    with pytest.raises(MediaError) as exc:
        assert_public_target("example.com", resolver=lambda host: ["127.0.0.1"])
    assert exc.value.code is VideoLinkError.NETWORK
    assert_public_target("example.com", resolver=lambda host: ["93.184.216.34"])


def test_assert_public_target_accepts_fake_ip_proxy_answer():
    # A TUN proxy in fake-IP mode answers every name from 198.18.0.0/15 and
    # routes the connection itself; the name is not a local service.
    assert_public_target("bilibili.com", resolver=lambda host: ["198.18.0.14"])


def test_assert_public_target_rejects_literal_fake_ip():
    with pytest.raises(MediaError) as exc:
        assert_public_target("198.18.0.13", resolver=lambda host: ["198.18.0.13"])
    assert exc.value.code is VideoLinkError.NETWORK


def test_assert_public_target_rejects_trailing_dot_literal():
    with pytest.raises(MediaError):
        assert_public_target("198.18.0.13.", resolver=lambda host: ["198.18.0.13"])


def test_assert_public_target_rejects_fake_ip_mixed_with_private():
    with pytest.raises(MediaError):
        assert_public_target(
            "example.com", resolver=lambda host: ["198.18.0.13", "10.0.0.1"]
        )


def test_validate_link_url_rejects_non_http_schemes():
    for url in ("file:///etc/passwd", "ftp://example.com/x", "javascript:alert(1)", ""):
        with pytest.raises(MediaError) as exc:
            validate_link_url(url)
        assert exc.value.code is VideoLinkError.NOT_SINGLE_MEDIA, url


def test_validate_link_url_rejects_overlong_url():
    with pytest.raises(MediaError) as exc:
        validate_link_url("https://example.com/" + "a" * 9000)
    assert exc.value.code is VideoLinkError.NOT_SINGLE_MEDIA


def test_validate_link_url_rejects_newline_and_userinfo():
    with pytest.raises(MediaError):
        validate_link_url("https://example.com/a\nb")
    with pytest.raises(MediaError):
        validate_link_url("https://user:pass@example.com/a")


def test_validate_link_url_rejects_channel_and_live_markers():
    for url in ("https://youtube.com/channel/UC123", "https://youtube.com/@handle",
                "https://youtube.com/live/abc"):
        with pytest.raises(MediaError) as exc:
            validate_link_url(url)
        assert exc.value.code is VideoLinkError.NOT_SINGLE_MEDIA, url


def test_validate_link_url_accepts_single_video_url():
    assert validate_link_url("https://example.com/watch?v=abc123") == "https://example.com/watch?v=abc123"


def test_resolve_link_rejects_playlist(store):
    with pytest.raises(MediaError) as exc:
        resolve_link("https://fixture.test/playlist", "none", _Cancel(), extractor=_extractor(store))
    assert exc.value.code is VideoLinkError.NOT_SINGLE_MEDIA


def test_resolve_link_rejects_live(store):
    with pytest.raises(MediaError) as exc:
        resolve_link("https://fixture.test/live", "none", _Cancel(), extractor=_extractor(store))
    assert exc.value.code is VideoLinkError.NOT_SINGLE_MEDIA


def test_resolve_link_rejects_private_redirect(store):
    with pytest.raises(MediaError) as exc:
        resolve_link("https://fixture.test/region", "none", _Cancel(), extractor=_extractor(store))
    assert exc.value.code is VideoLinkError.NETWORK


def test_resolve_link_rejects_login_fault(store):
    with pytest.raises(MediaError) as exc:
        resolve_link("https://fixture.test/login", "none", _Cancel(), extractor=_extractor(store))
    assert exc.value.code is VideoLinkError.LOGIN_REQUIRED


def test_resolve_link_rejects_oversized_duration(store):
    with pytest.raises(MediaError) as exc:
        resolve_link("https://fixture.test/too_long", "none", _Cancel(), extractor=_extractor(store))
    assert exc.value.code is VideoLinkError.MEDIA_TOO_LARGE


def test_resolve_link_returns_media_info(store):
    info = resolve_link("https://fixture.test/single_manual", "none", _Cancel(), extractor=_extractor(store))
    assert isinstance(info, MediaInfo)
    assert info.kind == "link"
    assert info.language == "en"
    assert len(info.subtitles) == 1
    assert info.subtitles[0].language == "en"
    assert len(info.audio_formats) == 1


def test_resolve_link_cancel_before_extraction(store):
    cancel = _Cancel()
    cancel.flag = True
    with pytest.raises(JobCancelled):
        resolve_link("https://fixture.test/single_manual", "none", cancel, extractor=_extractor(store))


def test_probe_local_file_reads_text_and_bitmap_tracks():
    def prober(path):
        return {
            "title": "local.mp4", "duration_ms": 60000, "language": "en",
            "has_audio": True,
            "text_tracks": [{"language": "en", "format": "srt", "index": 2}],
            "bitmap_tracks": [3],
        }

    info = probe_local_file("/tmp/local.mp4", _Cancel(), prober=prober)
    assert info.kind == "local"
    assert info.has_audio_track
    assert info.subtitles[0].track_index == 2
    assert info.bitmap_subtitle_tracks == (3,)


def test_probe_local_file_rejects_oversized_duration():
    def prober(path):
        return {"duration_ms": MAX_DURATION_MS + 1}

    with pytest.raises(MediaError) as exc:
        probe_local_file("/tmp/local.mp4", _Cancel(), prober=prober)
    assert exc.value.code is VideoLinkError.MEDIA_TOO_LARGE
