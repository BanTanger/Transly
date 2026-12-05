"""Source selection, download, extraction and cleanup (worker.py)."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.video import fixtures
from transly_engine.video.cookies.errors import VideoLinkError
from transly_engine.video.resolve import MediaError, MediaInfo, SubtitleTrack, AudioFormat
from transly_engine.video.worker import (
    cleanup,
    download_audio,
    download_subtitle,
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


def test_download_audio_rejects_oversized_file():
    info = _media_info(audio_formats=(AudioFormat(url="https://x/a.m4a", abr=128, filesize=3 * 1024 ** 3),))
    with pytest.raises(MediaError) as exc:
        download_audio(info, Path("/tmp/x"), _Cancel(), _downloader(_store()), lambda _d: 10 ** 12)
    assert exc.value.code is VideoLinkError.MEDIA_TOO_LARGE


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
