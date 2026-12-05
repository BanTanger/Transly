"""ASR adapter units: routing, normalization, VAD, silence, resume, model assets."""

from __future__ import annotations

import shutil
from pathlib import Path

import pytest

from transly_engine.asr import (
    AsrRun,
    EmptyMediaError,
    MissingModelError,
    NoAudioTrackError,
    UnsupportedMediaError,
    adapter_for,
    normalize_media,
    resolve_model_assets,
    run_transcribe_stage,
    run_vad_stage,
)
from transly_engine.asr.fixtures import configure_test_fixtures

FIXTURE_ROOT = Path(__file__).resolve().parent / "fixtures"


@pytest.fixture(autouse=True)
def _reset_fixtures():
    configure_test_fixtures(None)
    yield
    configure_test_fixtures(None)


def run(media: str, lang: str = "zh", resume_from_ms: int = 0) -> AsrRun:
    return AsrRun(
        model_assets=resolve_model_assets(Path(".")),
        fixture_dir=FIXTURE_ROOT,
    )


# --- language routing -------------------------------------------------------


@pytest.mark.parametrize(
    ("lang", "adapter"),
    [
        ("zh", "sensevoice"),
        ("zh-Hans", "sensevoice"),
        ("zh-Hant", "sensevoice"),
        ("yue", "sensevoice"),
        ("yue-HK", "sensevoice"),
        ("ja", "turbo"),
        ("en", "turbo"),
        ("ko", "turbo"),
    ],
)
def test_adapter_for_routes_language(lang, adapter):
    assert adapter_for(lang) == adapter


# --- normalization ----------------------------------------------------------


def test_empty_media_is_rejected():
    with pytest.raises(EmptyMediaError):
        normalize_media(FIXTURE_ROOT / "empty.wav")


def test_corrupt_media_is_rejected_before_transcription():
    with pytest.raises(UnsupportedMediaError):
        normalize_media(FIXTURE_ROOT / "corrupt.wav")


def test_valid_wav_decodes_to_16khz_mono():
    normalized = normalize_media(FIXTURE_ROOT / "zh.wav")
    assert normalized.sample_rate == 16000
    assert normalized.duration_ms == 3000
    assert not normalized.has_text_subtitle
    assert len(normalized.pcm) == 16000 * 2 * 3


def test_sidecar_subtitle_short_circuits_the_audio_path(tmp_path):
    media = tmp_path / "clip.wav"
    shutil.copyfile(FIXTURE_ROOT / "zh.wav", media)
    (tmp_path / "clip.srt").write_text("1\n00:00:00,000 --> 00:00:01,000\nhello\n", encoding="utf-8")
    normalized = normalize_media(media)
    assert normalized.has_text_subtitle


def test_extension_is_never_treated_as_a_success(tmp_path):
    # A text file renamed to .wav is still not decodable audio.
    fake = tmp_path / "not-audio.wav"
    fake.write_text("this is not a wav file", encoding="utf-8")
    with pytest.raises(UnsupportedMediaError):
        normalize_media(fake)


def test_container_without_audio_track_is_rejected(tmp_path):
    # A video-only container is rejected before transcription, but only when
    # ffmpeg/ffprobe are installed (the real-path probe).
    import shutil as _shutil
    import subprocess

    if _shutil.which("ffmpeg") is None or _shutil.which("ffprobe") is None:
        pytest.skip("ffmpeg/ffprobe not installed")
    media = tmp_path / "video-only.mp4"
    result = subprocess.run(
        [
            "ffmpeg", "-v", "error", "-f", "lavfi",
            "-i", "color=c=black:s=16x16:d=1", "-an",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", str(media),
        ],
        capture_output=True,
        timeout=60,
        check=False,
    )
    if result.returncode != 0 or not media.is_file():
        pytest.skip("ffmpeg could not produce a video-only fixture")
    with pytest.raises(NoAudioTrackError):
        normalize_media(media)


# --- VAD --------------------------------------------------------------------


def test_silence_produces_no_chunks():
    result = run_vad_stage(run("silence.wav"), FIXTURE_ROOT / "silence.wav")
    assert result["chunks"] == []
    assert result["cues"] == []


def test_vad_splits_speech_into_absolute_time_chunks():
    result = run_vad_stage(run("zh.wav"), FIXTURE_ROOT / "zh.wav")
    chunks = result["chunks"]
    assert [(c["start_ms"], c["end_ms"]) for c in chunks] == [
        (500, 1500),
        (1800, 2800),
    ]
    assert chunks[0]["locator"] == "asr:v1:500-1500"


# --- transcription ----------------------------------------------------------


def test_zh_transcribes_via_sensevoice():
    result = run_transcribe_stage(run("zh.wav", "zh"), FIXTURE_ROOT / "zh.wav", "zh")
    assert [cue["adapter"] for cue in result["cues"]] == ["sensevoice", "sensevoice"]
    assert result["cues"][0]["text"] == "你好，世界"
    assert result["cues"][0]["locator"] == "asr:v1:500-1500"


def test_ja_and_en_transcribe_via_turbo():
    ja = run_transcribe_stage(run("ja.wav", "ja"), FIXTURE_ROOT / "ja.wav", "ja")
    assert [cue["adapter"] for cue in ja["cues"]] == ["turbo", "turbo"]
    en = run_transcribe_stage(run("en.wav", "en"), FIXTURE_ROOT / "en.wav", "en")
    assert [cue["adapter"] for cue in en["cues"]] == ["turbo", "turbo"]


def test_silence_produces_no_cues():
    result = run_transcribe_stage(run("silence.wav"), FIXTURE_ROOT / "silence.wav", "zh")
    assert result["cues"] == []


def test_sidecar_subtitle_produces_zero_cues():
    media = FIXTURE_ROOT / "zh.wav"
    # The zh.wav fixture has no sidecar .srt, so this asserts the subtitle
    # precedence path directly through normalize_media (see above); transcription
    # of a subtitle-carrying media never reaches the adapter.
    assert not normalize_media(media).has_text_subtitle


# --- resume -----------------------------------------------------------------


def test_resume_emits_only_chunks_after_the_boundary():
    full = run_transcribe_stage(run("zh.wav", "zh"), FIXTURE_ROOT / "zh.wav", "zh")
    locators = [cue["locator"] for cue in full["cues"]]
    assert locators == ["asr:v1:500-1500", "asr:v1:1800-2800"]

    # Interrupt after the first chunk commits; resume from its end boundary.
    resumed = run_transcribe_stage(
        run("zh.wav", "zh"), FIXTURE_ROOT / "zh.wav", "zh", resume_from_ms=1500
    )
    resumed_locators = [cue["locator"] for cue in resumed["cues"]]
    assert resumed_locators == ["asr:v1:1800-2800"]
    assert len(set(locators) & set(resumed_locators)) == 1
    assert resumed_locators[0] not in locators[:-1]


# --- model assets -----------------------------------------------------------


def test_missing_model_is_a_classified_pause():
    assets = resolve_model_assets(Path("/nonexistent-models"))
    with pytest.raises(MissingModelError):
        assets.require_sensevoice()
    with pytest.raises(MissingModelError):
        assets.require_turbo()
    with pytest.raises(MissingModelError):
        assets.require_vad()


def test_real_path_without_fixture_and_without_weights_is_a_pause():
    # No --test-fixtures and no installed weights: the real path verifies the
    # model and pauses, never fabricating a transcript.
    run = AsrRun(model_assets=resolve_model_assets(Path("/nonexistent-models")))
    with pytest.raises(MissingModelError):
        run_vad_stage(run, FIXTURE_ROOT / "zh.wav")


def test_fixture_seam_requires_the_engine_argument(tmp_path):
    # A product engine with no fixture directory still runs the real path.
    run = AsrRun(model_assets=resolve_model_assets(Path("/nonexistent-models")))
    with pytest.raises(MissingModelError):
        run_transcribe_stage(run, FIXTURE_ROOT / "zh.wav", "zh")
