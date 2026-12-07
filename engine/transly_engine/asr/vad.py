"""Silero VAD chunking with a deterministic test-fixture seam.

The real path runs the ONNX Silero model through the bundled sherpa-onnx
runtime over 512-sample windows with the published hysteresis thresholds. The synthetic seam
reads per-media chunk boundaries from a fixture JSON and is enabled only by the
explicit ``--test-fixtures`` engine argument, so a product launch with the seam
directory set still runs the real model and pauses on missing weights.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path

from .errors import DependencyError
from .normalize import NormalizedAudio

__all__ = ["SpeechChunk", "run_vad"]

# Silero VAD windows and hysteresis from the whisper-vad reference: 512 samples
# at 16 kHz, speech starts above 0.5, ends below 0.35, with minimum speech and
# silence durations.
WINDOW_SAMPLES = 512
SPEECH_START = 0.5
SPEECH_END = 0.35
MIN_SPEECH_MS = 250
MIN_SILENCE_MS = 100


@dataclass(frozen=True, slots=True)
class SpeechChunk:
    """One speech segment with absolute source time, in milliseconds."""

    start_ms: int
    end_ms: int

    @property
    def locator(self) -> str:
        """The stable chunk address a resumed run deduplicates against."""

        return f"asr:v1:{self.start_ms}-{self.end_ms}"


def _fixture_chunks(fixture_dir: Path, media_path: Path) -> list[SpeechChunk]:
    fixture = fixture_dir / f"{media_path.stem}.asr.json"
    if not fixture.is_file():
        raise DependencyError(f"ASR fixture {fixture.name}")
    try:
        data = json.loads(fixture.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeDecodeError) as error:
        raise DependencyError(f"ASR fixture {fixture.name}") from error
    chunks = data.get("chunks") if isinstance(data, dict) else None
    if not isinstance(chunks, list):
        raise DependencyError(f"ASR fixture {fixture.name} has no chunks")
    result: list[SpeechChunk] = []
    for chunk in chunks:
        if not isinstance(chunk, dict):
            continue
        start = chunk.get("start_ms")
        end = chunk.get("end_ms")
        if isinstance(start, int) and isinstance(end, int) and 0 <= start < end:
            result.append(SpeechChunk(start_ms=start, end_ms=end))
    return result


def _real_silero_vad(normalized: NormalizedAudio, model_path: Path) -> list[SpeechChunk]:
    """Run the real Silero model over 16 kHz mono PCM through sherpa-onnx.

    The engine already ships the sherpa-onnx runtime for SenseVoice, and it
    embeds the ONNX Runtime CPU kernels. Driving the admitted Silero weight
    through it keeps one inference runtime in the sidecar and avoids a second
    `onnxruntime` package whose macOS CPU build rejects this model's
    ConvInteger node. The segmenter keeps the published hysteresis: speech over
    ``SPEECH_START`` with ``MIN_SPEECH_MS`` and ``MIN_SILENCE_MS`` bounds.
    """

    try:
        import numpy as np
        import sherpa_onnx
    except ImportError as error:  # pragma: no cover - dependency seam
        raise DependencyError("sherpa-onnx") from error

    config = sherpa_onnx.VadModelConfig()
    config.silero_vad.model = str(model_path)
    config.silero_vad.threshold = SPEECH_START
    config.silero_vad.min_silence_duration = MIN_SILENCE_MS / 1000.0
    config.silero_vad.min_speech_duration = MIN_SPEECH_MS / 1000.0
    config.silero_vad.window_size = WINDOW_SAMPLES
    config.sample_rate = normalized.sample_rate
    # The detector keeps a bounded ring buffer; draining after every window
    # keeps a four-hour file from growing it.
    detector = sherpa_onnx.VoiceActivityDetector(config, buffer_size_in_seconds=60)

    samples = np.frombuffer(normalized.pcm, dtype=np.int16).astype(np.float32) / 32768.0
    rate = normalized.sample_rate
    chunks: list[SpeechChunk] = []

    def drain() -> None:
        while not detector.empty():
            segment = detector.front
            # `front` is a view into the detector's buffer; `pop` empties it, so
            # both fields are read first.
            start = segment.start
            length = len(np.asarray(segment.samples))
            detector.pop()
            start_ms = round(start * 1000 / rate)
            end_ms = start_ms + round(length * 1000 / rate)
            if end_ms - start_ms >= MIN_SPEECH_MS:
                chunks.append(SpeechChunk(start_ms=start_ms, end_ms=end_ms))

    for offset in range(0, len(samples), WINDOW_SAMPLES):
        detector.accept_waveform(samples[offset : offset + WINDOW_SAMPLES])
        drain()
    detector.flush()
    drain()
    return chunks


def run_vad(
    normalized: NormalizedAudio,
    model_assets: object,
    media_path: Path,
    fixture_dir: Path | None,
) -> list[SpeechChunk]:
    """Return the ordered speech chunks for one normalized media file.

    A subtitle-precedence result and silence both produce no chunks; the former
    because the adapter never runs, the latter because VAD finds no speech.
    """

    if normalized.has_text_subtitle:
        return []
    if fixture_dir is not None:
        return _fixture_chunks(fixture_dir, media_path)
    model_dir = model_assets.require_vad()  # raises MissingModelError
    return _real_silero_vad(normalized, model_dir / "onnx" / "model_int8.onnx")
