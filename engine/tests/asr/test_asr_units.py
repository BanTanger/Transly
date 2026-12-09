"""ASR adapter units: routing, normalization, VAD, silence, resume, model assets."""

from __future__ import annotations

import hashlib
import json
import shutil
import sys
from pathlib import Path

import pytest

from transly_engine.asr import (
    AsrRun,
    DependencyError,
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
from transly_engine.asr.transcribe import _real_turbo, run_transcribe
from transly_engine.asr.fixtures import configure_test_fixtures
from transly_engine.asr.model_assets import (
    SILERO_VAD,
    SILERO_VAD_GGML,
    TURBO_CT2,
    TURBO_GGML,
    ModelAssets,
    ModelRequirement,
)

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


def test_sidecar_subtitle_produces_zero_cues(tmp_path):
    # A media that really carries a sidecar text subtitle must short-circuit the
    # audio path: no VAD/ASR adapter runs, so the cues are empty even when the
    # models root is missing (any adapter call would raise MissingModelError).
    media = tmp_path / "clip.wav"
    shutil.copyfile(FIXTURE_ROOT / "zh.wav", media)
    (tmp_path / "clip.srt").write_text(
        "1\n00:00:00,000 --> 00:00:01,000\nhello\n", encoding="utf-8"
    )
    run = AsrRun(model_assets=resolve_model_assets(Path("/nonexistent-models")))
    assert normalize_media(media).has_text_subtitle
    assert run_transcribe_stage(run, media, "zh") == {"cues": []}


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


def test_resume_at_a_chunk_start_keeps_that_chunk():
    # VAD chunks are non-overlapping absolute-time segments, so the commit
    # boundary is a direct filter: a chunk that starts exactly at the boundary is
    # not yet committed and is re-emitted, never dropped with the earlier chunk.
    resumed = run_transcribe_stage(
        run("zh.wav", "zh"), FIXTURE_ROOT / "zh.wav", "zh", resume_from_ms=500
    )
    assert [cue["locator"] for cue in resumed["cues"]] == [
        "asr:v1:500-1500",
        "asr:v1:1800-2800",
    ]


# --- model assets -----------------------------------------------------------


def test_missing_model_is_a_classified_pause():
    assets = resolve_model_assets(Path("/nonexistent-models"))
    with pytest.raises(MissingModelError):
        assets.require_sensevoice()
    with pytest.raises(MissingModelError):
        assets.require_turbo()
    with pytest.raises(MissingModelError):
        assets.require_vad()


_FAKE_MEMBERS: dict[str, dict[str, bytes]] = {
    "silero-vad-onnx": {"onnx/model_int8.onnx": b"onnx-vad"},
    "silero-vad-ggml": {"ggml-silero-v5.1.2.bin": b"ggml-vad"},
    "whisper-turbo-ct2": {
        "model.bin": b"ct2-model",
        "config.json": b"{}",
        "tokenizer.json": b"{}",
        "vocabulary.json": b"{}",
    },
    "whisper-turbo-ggml": {"ggml-large-v3-turbo.bin": b"ggml-turbo"},
}


def _granted_assets(tmp_path: Path, present: set[str]) -> ModelAssets:
    """A fake catalog-consistent install with content-derived hashes.

    Only the named model ids are installed; their receipts carry the fake bytes'
    SHA-256 so ``_verify`` passes without real weights. Absent ids fall back to
    the real catalog constants and simply never resolve.
    """

    root = tmp_path / "models"
    requirements: dict[str, ModelRequirement] = {}
    for model_id in present:
        asset_dir = root / "installed" / model_id
        files_dir = asset_dir / "files"
        files: list[tuple[str, str]] = []
        for relative, content in _FAKE_MEMBERS[model_id].items():
            path = files_dir / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            files.append((relative, hashlib.sha256(content).hexdigest()))
        asset_dir.mkdir(parents=True, exist_ok=True)
        (asset_dir / "manifest.json").write_text(
            json.dumps({"id": model_id}), encoding="utf-8"
        )
        requirements[model_id] = ModelRequirement(model_id, tuple(files))
    return ModelAssets(
        root=root,
        silero_vad=requirements.get("silero-vad-onnx", SILERO_VAD),
        silero_vad_ggml=requirements.get("silero-vad-ggml", SILERO_VAD_GGML),
        turbo_ct2=requirements.get("whisper-turbo-ct2", TURBO_CT2),
        turbo_ggml=requirements.get("whisper-turbo-ggml", TURBO_GGML),
    )


def test_ct2_variant_resolves_onnx_vad(tmp_path):
    assets = _granted_assets(tmp_path, {"silero-vad-onnx", "whisper-turbo-ct2"})
    turbo = assets.require_turbo()
    assert turbo.variant == "ct2"
    assert (turbo.model_dir / "model.bin").is_file()
    assert (turbo.vad_dir / "onnx" / "model_int8.onnx").is_file()


def test_ggml_variant_resolves_ggml_vad(tmp_path):
    # A catalog-consistent ggml install (ggml VAD + ggml turbo) must not pause on
    # a missing onnx VAD; it resolves the ggml variant with its own VAD.
    assets = _granted_assets(tmp_path, {"silero-vad-ggml", "whisper-turbo-ggml"})
    turbo = assets.require_turbo()
    assert turbo.variant == "ggml"
    assert (turbo.model_dir / "ggml-large-v3-turbo.bin").is_file()
    assert (turbo.vad_dir / "ggml-silero-v5.1.2.bin").is_file()


def test_ggml_only_install_is_a_missing_runtime(tmp_path):
    # Use a language SenseVoice does not cover so the new auto/en fallback (#149)
    # does not swallow this packaging fault.
    assets = _granted_assets(tmp_path, {"silero-vad-ggml", "whisper-turbo-ggml"})
    normalized = normalize_media(FIXTURE_ROOT / "zh.wav")
    with pytest.raises(DependencyError, match="whisper-cli"):
        run_transcribe(normalized, [], assets, FIXTURE_ROOT / "zh.wav", None, "fr")


def test_auto_falls_back_to_sensevoice_when_turbo_runtime_is_missing(monkeypatch, tmp_path):
    assets = _granted_assets(tmp_path, {"silero-vad-onnx", "whisper-turbo-ct2"})
    monkeypatch.setattr(ModelAssets, "require_sensevoice", lambda self: tmp_path)
    seen: dict[str, object] = {}

    def boom(*_args, **_kwargs):
        raise DependencyError("faster-whisper")

    def fake(normalized, model_dir, chunks):
        seen["model_dir"] = model_dir
        return []

    monkeypatch.setattr("transly_engine.asr.transcribe._real_turbo", boom)
    monkeypatch.setattr("transly_engine.asr.transcribe._real_sensevoice", fake)
    normalized = normalize_media(FIXTURE_ROOT / "zh.wav")
    assert run_transcribe(normalized, [], assets, FIXTURE_ROOT / "zh.wav", None, "auto") == []
    assert seen["model_dir"] == tmp_path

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


# --- multilingual fallback --------------------------------------------------


def test_turbo_language_falls_back_to_the_shipped_sensevoice(monkeypatch, tmp_path):
    # Only the multilingual SenseVoice weights are installed. A language it
    # covers must transcribe with it instead of pausing on a missing turbo.
    assets = _granted_assets(tmp_path, {"silero-vad-onnx"})
    monkeypatch.setattr(ModelAssets, "require_sensevoice", lambda self: tmp_path)
    seen: dict[str, object] = {}

    def fake(normalized, model_dir, chunks):
        seen["model_dir"] = model_dir
        return []

    monkeypatch.setattr("transly_engine.asr.transcribe._real_sensevoice", fake)
    normalized = normalize_media(FIXTURE_ROOT / "ja.wav")
    assert run_transcribe(normalized, [], assets, FIXTURE_ROOT / "ja.wav", None, "ja") == []
    assert seen["model_dir"] == tmp_path


def test_language_outside_sensevoice_still_pauses_without_turbo(monkeypatch, tmp_path):
    assets = _granted_assets(tmp_path, {"silero-vad-onnx"})
    normalized = normalize_media(FIXTURE_ROOT / "ja.wav")
    with pytest.raises(MissingModelError):
        run_transcribe(normalized, [], assets, FIXTURE_ROOT / "ja.wav", None, "ru")


def test_missing_turbo_runtime_falls_back_to_the_shipped_sensevoice(monkeypatch, tmp_path):
    # The CT2 weights are installed but the packaged engine ships no
    # faster-whisper/ctranslate2, so resolving the weights succeeds and running
    # them raises DependencyError. Source language `auto` must still transcribe
    # with the multilingual SenseVoice instead of failing the run.
    assets = _granted_assets(tmp_path, {"silero-vad-onnx", "whisper-turbo-ct2"})
    monkeypatch.setitem(sys.modules, "faster_whisper", None)
    monkeypatch.setattr(ModelAssets, "require_sensevoice", lambda self: tmp_path)
    seen: dict[str, object] = {}

    def fake(normalized, model_dir, chunks):
        seen["model_dir"] = model_dir
        return []

    monkeypatch.setattr("transly_engine.asr.transcribe._real_sensevoice", fake)
    normalized = normalize_media(FIXTURE_ROOT / "zh.wav")
    assert run_transcribe(normalized, [], assets, FIXTURE_ROOT / "zh.wav", None, "auto") == []
    assert seen["model_dir"] == tmp_path


def test_language_outside_sensevoice_keeps_the_missing_runtime(monkeypatch, tmp_path):
    # `ru` is not on SenseVoice's model card, so a turbo runtime the package
    # cannot load stays the error instead of decoding with the wrong model.
    assets = _granted_assets(tmp_path, {"silero-vad-onnx", "whisper-turbo-ct2"})
    monkeypatch.setitem(sys.modules, "faster_whisper", None)
    normalized = normalize_media(FIXTURE_ROOT / "ja.wav")
    with pytest.raises(DependencyError, match="faster-whisper"):
        run_transcribe(normalized, [], assets, FIXTURE_ROOT / "ja.wav", None, "ru")
