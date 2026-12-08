"""Language-routed ASR transcription (SenseVoice CPU / turbo) with a seam.

zh/yue run ``sensevoice-small-int8`` on CPU; every other language runs the
installed ``whisper-turbo`` platform variant (CT2 through faster-whisper; the
ggml variant is not bundled and classifies as a missing runtime). The route is a
pure function of the BCP47 source language, so a wrong adapter for a language is
a unit failure, not a runtime heuristic. The synthetic seam reads text and the
adapter name from the same per-media fixture JSON the VAD seam uses, and is
enabled only by the explicit ``--test-fixtures`` engine argument.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path

from .errors import DependencyError, MissingModelError
from .normalize import NormalizedAudio
from .vad import SpeechChunk

__all__ = ["Transcription", "adapter_for", "run_transcribe", "sensevoice_capable"]

# The two closed adapters. Rust re-checks this closed set on every returned cue.
SENSEVOICE = "sensevoice"
TURBO = "turbo"

# Languages `sensevoice-small-int8` decodes (its model card names zh/en/ja/ko/yue).
# `auto`/`und` let its built-in language identification decide.
SENSEVOICE_LANGUAGES = frozenset({"zh", "yue", "en", "ja", "ko", "auto", "und"})


def _primary(source_lang: str) -> str:
    return source_lang.lower().split("-", 1)[0]


def adapter_for(source_lang: str) -> str:
    """Return the adapter for a BCP47 source language.

    Chinese and Cantonese prefer SenseVoice CPU; every other language prefers
    the installed turbo platform variant (docs/design/16-model-manager.md §3).
    """

    return SENSEVOICE if _primary(source_lang) in {"zh", "yue"} else TURBO


def sensevoice_capable(source_lang: str) -> bool:
    """Whether the multilingual SenseVoice variant covers this language."""

    return _primary(source_lang) in SENSEVOICE_LANGUAGES or source_lang.lower() in {
        "auto",
        "und",
    }


@dataclass(frozen=True, slots=True)
class Transcription:
    """One transcribed chunk with absolute source time and a stable locator."""

    text: str
    start_ms: int
    end_ms: int
    adapter: str

    @property
    def locator(self) -> str:
        return f"asr:v1:{self.start_ms}-{self.end_ms}"

    def to_dict(self) -> dict[str, object]:
        return {
            "text": self.text,
            "start_ms": self.start_ms,
            "end_ms": self.end_ms,
            "locator": self.locator,
            "adapter": self.adapter,
        }


def _fixture_transcriptions(
    fixture_dir: Path, media_path: Path, adapter: str, chunks: list[SpeechChunk]
) -> list[Transcription]:
    fixture = fixture_dir / f"{media_path.stem}.asr.json"
    if not fixture.is_file():
        raise DependencyError(f"ASR fixture {fixture.name}")
    try:
        data = json.loads(fixture.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise DependencyError(f"ASR fixture {fixture.name}") from error
    entries = data.get("chunks") if isinstance(data, dict) else None
    if not isinstance(entries, list):
        raise DependencyError(f"ASR fixture {fixture.name} has no chunks")
    by_time = {
        (item.get("start_ms"), item.get("end_ms")): item
        for item in entries
        if isinstance(item, dict)
    }
    transcriptions: list[Transcription] = []
    for chunk in chunks:
        item = by_time.get((chunk.start_ms, chunk.end_ms))
        text = item.get("text") if isinstance(item, dict) else None
        if isinstance(text, str) and text:
            transcriptions.append(
                Transcription(
                    text=text,
                    start_ms=chunk.start_ms,
                    end_ms=chunk.end_ms,
                    adapter=adapter,
                )
            )
    return transcriptions


def _real_sensevoice(
    normalized: NormalizedAudio, model_dir: Path, chunks: list[SpeechChunk]
) -> list[Transcription]:
    """Run sherpa-onnx SenseVoice on the granted CPU model.

    Real inference is exercised only when the granted weights are installed; the
    correctness of this path is NOT VERIFIED in this worktree.
    """

    try:
        import sherpa_onnx
    except ImportError as error:  # pragma: no cover - dependency seam
        raise DependencyError("sherpa-onnx") from error
    recognizer = sherpa_onnx.OfflineRecognizer.from_sense_voice(
        model=str(model_dir / "model.int8.onnx"),
        tokens=str(model_dir / "tokens.txt"),
        num_threads=1,
        use_itn=False,
        debug=False,
    )
    import numpy as np

    # One decode per VAD chunk, feeding the normalized PCM directly: sherpa's
    # 2.x OfflineStream reads samples, not a file path.
    samples = np.frombuffer(normalized.pcm, dtype=np.int16)
    rate = normalized.sample_rate
    transcriptions: list[Transcription] = []
    for chunk in chunks:
        start = chunk.start_ms * rate // 1000
        end = chunk.end_ms * rate // 1000
        waveform = samples[start:end].astype(np.float32) / 32768.0
        stream = recognizer.create_stream()
        stream.accept_waveform(rate, waveform)
        recognizer.decode_stream(stream)
        text = stream.result.text.strip()
        if text:
            transcriptions.append(
                Transcription(text, chunk.start_ms, chunk.end_ms, SENSEVOICE)
            )
    return transcriptions


def _real_turbo(
    normalized: NormalizedAudio, turbo: object, chunks: list[SpeechChunk]
) -> list[Transcription]:
    """Run the resolved turbo platform variant.

    The CT2 variant runs through faster-whisper. The ggml variant's weights are
    granted but the whisper.cpp ``whisper-cli`` binary is not bundled with the
    engine, so it is classified as a missing runtime, never a ggml directory
    handed to CTranslate2.

    Real inference is exercised only when the granted weights are installed; the
    correctness of this path is NOT VERIFIED in this worktree.
    """

    if turbo.variant == "ggml":  # type: ignore[attr-defined]
        raise DependencyError("whisper-cli")
    try:
        from faster_whisper import WhisperModel
    except ImportError as error:  # pragma: no cover - dependency seam
        raise DependencyError("faster-whisper") from error
    model = WhisperModel(str(turbo.model_dir), device="cpu", compute_type="int8")  # type: ignore[attr-defined]
    transcriptions: list[Transcription] = []
    for chunk in chunks:
        segments, _info = model.transcribe(
            chunk_bytes(normalized, chunk),
            language=None,
            task="transcribe",
            vad_filter=False,
        )
        text = "".join(segment.text for segment in segments).strip()
        if text:
            transcriptions.append(
                Transcription(text, chunk.start_ms, chunk.end_ms, TURBO)
            )
    return transcriptions


def chunk_bytes(normalized: NormalizedAudio, chunk: SpeechChunk) -> bytes:
    start = chunk.start_ms * normalized.sample_rate // 1000
    end = chunk.end_ms * normalized.sample_rate // 1000
    return normalized.pcm[start * 2 : end * 2]


def run_transcribe(
    normalized: NormalizedAudio,
    chunks: list[SpeechChunk],
    model_assets: object,
    media_path: Path,
    fixture_dir: Path | None,
    source_lang: str,
) -> list[Transcription]:
    """Transcribe the ordered chunks with the language-routed adapter."""

    if normalized.has_text_subtitle:
        return []
    adapter = adapter_for(source_lang)
    if fixture_dir is not None:
        return _fixture_transcriptions(fixture_dir, media_path, adapter, chunks)
    if adapter == SENSEVOICE:
        model_dir = model_assets.require_sensevoice()  # raises MissingModelError
        return _real_sensevoice(normalized, model_dir, chunks)
    try:
        turbo = model_assets.require_turbo()
    except MissingModelError:
        # SenseVoice is the model that ships with the launcher. When the turbo
        # variant for this language is not installed, its multilingual sibling
        # still decodes the languages on its model card; outside that set the
        # pause stands instead of guessing.
        if not sensevoice_capable(source_lang):
            raise
        model_dir = model_assets.require_sensevoice()
        return _real_sensevoice(normalized, model_dir, chunks)
    try:
        return _real_turbo(normalized, turbo, chunks)
    except DependencyError:
        # Release builds may lack faster-whisper; SenseVoice-capable langs fall back (#149).
        if not sensevoice_capable(source_lang):
            raise
        model_dir = model_assets.require_sensevoice()
        return _real_sensevoice(normalized, model_dir, chunks)
