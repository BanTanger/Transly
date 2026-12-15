"""Source selection, download, extraction and cleanup (worker.py)."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.video import fixtures
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import (
    MediaError,
    MediaInfo,
    SubtitleTrack,
    AudioFormat,
    VideoFormat,
)
from transly_engine.video.worker import (
    cleanup,
    download_audio,
    download_subtitle,
    download_video,
    extract_audio,
    extract_bitmap_subtitle,
    language_match_level,
    select_subtitle,
)

FIXTURE_ROOT = Path(__file__).resolve().parents[4] / "tests" / "fixtures" / "video"


class _Cancel:
    def __init__(self) -> None:
        self.flag = False

    def is_set(self) -> bool:
        return self.flag


def _media_info(**overrides):
    fields = dict(
        kind="link",
        title="t",
        duration_ms=60000,
        language="en",
        subtitles=(),
        automatic_captions=(),
        bitmap_subtitle_tracks=(),
        audio_formats=(AudioFormat(url="https://fixture.test/a.m4a", abr=128, filesize=4096),),
        has_audio_track=True,
    )
    fields.update(overrides)
    return MediaInfo(**fields)


def _store():
    return fixtures.FixtureMediaStore(FIXTURE_ROOT)


def _downloader(store):
    return fixtures.fixture_downloader(store)


def test_language_match_level_exact_variant_base_and_mismatch():
    assert language_match_level("en", "en") == 0
    assert language_match_level("zh-Hans", "zh-Hans-CN") == 1
    assert language_match_level("zh-Hans", "zh-Hant") is None
    assert language_match_level("en", "en-GB") == 2
    assert language_match_level("en", "fr") is None


def test_select_subtitle_manual_beats_automatic():
    info = _media_info(
        subtitles=(SubtitleTrack("en", "manual", ("srt",), "https://x/en.srt"),),
        automatic_captions=(SubtitleTrack("en", "automatic", ("srt",), "https://x/en.auto.srt"),),
    )
    selection = select_subtitle(info, "en")
    assert selection.choice is not None
    assert selection.choice.source == "manual"
    assert selection.choice.language == "en"


def test_select_subtitle_prefers_best_format():
    info = _media_info(
        subtitles=(SubtitleTrack("en", "manual", ("srt", "json3"), "https://x/en.json3"),),
    )
    selection = select_subtitle(info, "en")
    assert selection.choice.format == "json3"


def test_select_subtitle_auto_uses_original_language():
    info = _media_info(
        language="en",
        subtitles=(SubtitleTrack("en", "manual", ("srt",), "https://x/en.srt"),),
    )
    selection = select_subtitle(info, "auto")
    assert selection.choice.language == "en"


def test_select_subtitle_auto_single_manual_without_original():
    info = _media_info(
        language=None,
        subtitles=(SubtitleTrack("en", "manual", ("srt",), "https://x/en.srt"),),
    )
    selection = select_subtitle(info, "auto")
    assert selection.choice.language == "en"


def test_select_subtitle_auto_ambiguous_requires_language():
    info = _media_info(
        language=None,
        subtitles=(
            SubtitleTrack("zh-Hans", "manual", ("srt",), "https://x/zh.srt"),
            SubtitleTrack("en", "manual", ("srt",), "https://x/en.srt"),
        ),
    )
    selection = select_subtitle(info, "auto")
    assert selection.choice is None
    assert set(selection.required_languages) == {"en", "zh-Hans"}


def test_select_subtitle_no_candidate_falls_through():
    info = _media_info(language="en", subtitles=(), automatic_captions=())
    selection = select_subtitle(info, "en")
    assert selection.choice is None
    assert not selection.required_languages


def test_select_subtitle_picks_a_local_track_without_a_url():
    info = _media_info(
        language="en",
        subtitles=(SubtitleTrack("en", "manual", ("srt",), url=None, track_index=2),),
    )
    selection = select_subtitle(info, "en")
    assert selection.choice is not None
    assert selection.choice.url is None
    assert selection.choice.track_index == 2


def test_download_subtitle_writes_file(tmp_path):
    store = _store()
    info = _media_info(
        subtitles=(SubtitleTrack("en", "manual", ("srt",), "https://fixture.test/single_auto.en.srt"),),
    )
    choice = select_subtitle(info, "en").choice
    path = download_subtitle(choice, tmp_path, _Cancel(), _downloader(store))
    assert path.is_file()
    assert "Auto caption" in path.read_text(encoding="utf-8")


def test_download_audio_rejects_no_audio_format():
    info = _media_info(audio_formats=())
    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), _downloader(_store()), lambda _d: 10 ** 12)
    assert exc.value.code is VideoLinkError.NO_AUDIO_FORMAT


def test_download_audio_rejects_oversized_media():
    info = _media_info(duration_ms=4 * 60 * 60 * 1000 + 1)
    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), _downloader(_store()), lambda _d: 10 ** 12)
    assert exc.value.code is VideoLinkError.MEDIA_TOO_LARGE


def test_download_audio_accepts_a_file_over_two_gib(tmp_path):
    # #127: the fixed 2 GiB cap only refused legitimate long media. Disk room,
    # the wall clock and the stall timeout are the bounds.
    info = _media_info(audio_formats=(AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=3 * 1024 ** 3),))
    path = download_audio(info, tmp_path, _Cancel(), _downloader(_store()), lambda _d: 10 ** 12)
    assert path.is_file()


def test_download_audio_rejects_insufficient_free_space():
    info = _media_info(audio_formats=(AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=4096),))
    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), _downloader(_store()), lambda _d: 1024)
    assert exc.value.code is VideoLinkError.DISK_FULL


def test_download_audio_downloads_pure_audio(tmp_path):
    info = _media_info(audio_formats=(AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=4096),))
    path = download_audio(info, tmp_path, _Cancel(), _downloader(_store()), lambda _d: 10 ** 12)
    assert path.is_file()


def test_extract_audio_materializes_fixture(tmp_path):
    store = _store()

    def ffmpeg(args, work_dir):
        (work_dir / "extracted.wav").write_bytes(b"RIFF")
        return 0

    path = extract_audio("/tmp/x.mp4", tmp_path, ffmpeg)
    assert path.name == "extracted.wav"
    assert path.is_file()


def test_extract_audio_failure_is_mapped(tmp_path):
    with pytest.raises(MediaError) as exc:
        extract_audio("/tmp/x.mp4", tmp_path, lambda _a, _d: 1)
    assert exc.value.code is VideoLinkError.EXTRACTION_FAILED


def test_extract_bitmap_subtitle_materializes_frames(tmp_path):
    def ffmpeg(args, work_dir):
        (work_dir / "bitmap.png").write_bytes(b"PNG")
        return 0

    frames = extract_bitmap_subtitle("/tmp/x.mkv", 3, tmp_path, ffmpeg)
    assert len(frames) == 1


def test_cleanup_removes_directory(tmp_path):
    target = tmp_path / "media"
    target.mkdir()
    (target / "part.mp4").write_bytes(b"x")
    cleanup(target)
    assert not target.exists()


def test_cleanup_ignores_an_already_gone_root(tmp_path):
    cleanup(tmp_path / "missing")


def test_cleanup_surfaces_removal_failure(tmp_path, monkeypatch):
    import shutil

    target = tmp_path / "media"
    target.mkdir()

    def fail_rmtree(_path, **kwargs):
        raise OSError("locked")

    monkeypatch.setattr(shutil, "rmtree", fail_rmtree)
    with pytest.raises(MediaError) as exc:
        cleanup(target)
    assert exc.value.code is VideoLinkError.CLEANUP_FAILED


def test_rate_limit_gate_blocks_a_second_download_within_the_cooldown(monkeypatch):
    from transly_engine.video import worker

    monkeypatch.setattr(worker, "_rate_limited_at", None)
    info = _media_info(audio_formats=(AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=4096),))
    store = _store()

    # The first download is rate limited, which records the cooldown start.
    def rate_limited(_url, _dir, _headers, _filesize):
        raise MediaError(VideoLinkError.RATE_LIMITED, detail="429")

    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), rate_limited, lambda _d: 10 ** 12, clock=lambda: 0.0)
    assert exc.value.code is VideoLinkError.RATE_LIMITED

    # A second download within 60 s is refused before any network work.
    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), _downloader(store), lambda _d: 10 ** 12, clock=lambda: 30.0)
    assert exc.value.code is VideoLinkError.RATE_LIMITED
    assert "retry in" in exc.value.detail


def test_rate_limit_gate_resets_once_the_cooldown_elapses(monkeypatch, tmp_path):
    from transly_engine.video import worker

    monkeypatch.setattr(worker, "_rate_limited_at", None)
    info = _media_info(audio_formats=(AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=4096),))
    store = _store()

    def rate_limited(_url, _dir, _headers, _filesize):
        raise MediaError(VideoLinkError.RATE_LIMITED, detail="429")

    with pytest.raises(MediaError):
        download_audio(info, Path("/tmp/x"), _Cancel(), rate_limited, lambda _d: 10 ** 12, clock=lambda: 0.0)

    # After 60 s the gate is clear and the download proceeds.
    path = download_audio(info, tmp_path, _Cancel(), _downloader(store), lambda _d: 10 ** 12, clock=lambda: 61.0)
    assert path.is_file()


def test_language_wait_deadline_is_ten_minutes():
    from transly_engine.video.worker import LANGUAGE_WAIT_SECONDS, language_wait_deadline

    assert language_wait_deadline(100.0) == 100.0 + LANGUAGE_WAIT_SECONDS


def test_assert_language_wait_times_out_only_after_the_deadline():
    from transly_engine.video.worker import assert_language_wait

    # Before the deadline the wait is still open.
    assert_language_wait(700.0, 699.9)
    # At or past the deadline it becomes VL_TIMEOUT.
    with pytest.raises(MediaError) as exc:
        assert_language_wait(700.0, 700.0)
    assert exc.value.code is VideoLinkError.TIMEOUT


def test_select_subtitle_explicit_language_never_waits():
    info = _media_info(
        language=None,
        subtitles=(
            SubtitleTrack("zh-Hans", "manual", ("srt",), "https://x/zh.srt"),
            SubtitleTrack("en", "manual", ("srt",), "https://x/en.srt"),
        ),
    )
    selection = select_subtitle(info, "en")
    assert selection.choice is not None
    assert selection.choice.language == "en"
    assert not selection.required_languages


def test_download_audio_forwards_the_extractor_headers(tmp_path):
    # The signed URL alone 403s on real CDNs; the worker must pass the
    # format's headers through to the downloader instead of a bare fetch.
    fmt = AudioFormat(
        url="https://fixture.test/a.m4a",
        abr=64,
        filesize=1024,
        http_headers=(("Referer", "https://site.test/v/1"),),
    )
    info = _media_info(audio_formats=(fmt,))
    seen: dict[str, object] = {}

    def download(url, work_dir, headers, filesize):
        seen["filesize"] = filesize
        seen["url"] = url
        seen["headers"] = headers
        return work_dir / "a.m4a"

    download_audio(info, tmp_path, _Cancel(), download, lambda _d: 10 ** 12)
    assert seen == {"url": fmt.url, "headers": (("Referer", "https://site.test/v/1"),), "filesize": 1024}


def test_download_video_rejects_no_picture():
    info = _media_info(video_formats=())
    with pytest.raises(MediaError) as exc:
        download_video(
            info,
            Path("/tmp/x"),
            _Cancel(),
            _downloader(_store()),
            lambda _args, _work: 0,
            lambda _dir: 10 ** 12,
        )
    assert exc.value.code is VideoLinkError.EXTRACTION_FAILED


def test_download_video_accepts_a_picture_over_two_gib(tmp_path):
    # #127: the picture is a best-effort playback cache, so its size is bounded
    # by free disk instead of an arbitrary byte cap.
    info = _media_info(
        video_formats=(
            VideoFormat(url="https://fixture.test/no_subtitle.wav", height=720, filesize=3 * 1024 ** 3, vcodec="avc1", ext="mp4"),
        ),
        audio_formats=(),
    )
    def fake_ffmpeg(args, _work):
        Path(args[-1]).write_bytes(b"muxed")
        return 0

    playback = download_video(
        info,
        tmp_path,
        _Cancel(),
        _downloader(_store()),
        fake_ffmpeg,
        lambda _dir: 10 ** 12,
    )
    assert playback.path.is_file()


def test_download_video_muxes_a_dash_picture_and_audio(tmp_path):
    info = _media_info(
        video_formats=(
            VideoFormat(
                url="https://fixture.test/no_subtitle.wav",
                width=1280,
                height=720,
                filesize=4096,
                vcodec="avc1.64001f",
                ext="mp4",
            ),
        ),
        audio_formats=(
            AudioFormat(url="https://fixture.test/single_manual.m4a", abr=128, filesize=4096),
        ),
    )
    calls: list[tuple[str, ...]] = []

    def ffmpeg(args, work_dir):
        calls.append(tuple(args))
        target = Path(args[-1])
        target.write_bytes(b"muxed")
        return 0

    playback = download_video(
        info,
        tmp_path,
        _Cancel(),
        _downloader(_store()),
        ffmpeg,
        lambda _dir: 10 ** 12,
    )
    assert playback.path.is_file()
    assert playback.mime_type == "video/mp4"
    assert playback.audio_path is not None and playback.audio_path.is_file()
    joined = " ".join(calls[0])
    assert "no_subtitle.wav" in joined and "single_manual.m4a" in joined


def test_download_video_accepts_a_combined_format(tmp_path):
    info = _media_info(
        video_formats=(
            VideoFormat(
                url="https://fixture.test/single_manual.m4a",
                width=1280,
                height=720,
                filesize=4096,
                vcodec="avc1",
                acodec="mp4a",
                ext="mp4",
            ),
        ),
    )

    def ffmpeg(args, work_dir):
        Path(args[-1]).write_bytes(b"muxed")
        return 0

    playback = download_video(
        info,
        tmp_path,
        _Cancel(),
        _downloader(_store()),
        ffmpeg,
        lambda _dir: 10 ** 12,
    )
    assert playback.audio_path is None
    assert playback.path.is_file()
