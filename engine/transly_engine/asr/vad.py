"""Silero VAD chunking with a deterministic test-fixture seam.

The real path runs the ONNX Silero model over 512-sample windows and merges
speech windows with the published hysteresis thresholds. The synthetic seam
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
    """Run the real ONNX Silero model over 16 kHz mono PCM.

    Real inference is exercised only when the granted weights are installed; the
    correctness of this path is NOT VERIFIED in this worktree.
    """

    try:
        import numpy as np
        import onnxruntime
    except ImportError as error:  # pragma: no cover - dependency seam
        raise DependencyError("onnxruntime") from error
    session = onnxruntime.InferenceSession(
        str(model_path), providers=["CPUExecutionProvider"]
    )
    samples = np.frombuffer(normalized.pcm, dtype=np.int16).astype(np.float32) / 32768.0
    input_name = session.get_inputs()[0].name
    output_name = session.get_outputs()[0].name

    probabilities: list[float] = []
    for offset in range(0, len(samples) - WINDOW_SAMPLES + 1, WINDOW_SAMPLES):
        window = samples[offset : offset + WINDOW_SAMPLES].reshape(1, -1)
        (probability,) = session.run([output_name], {input_name: window})
        probabilities.append(float(np.asarray(probability).reshape(-1)[0]))

    step_ms = WINDOW_SAMPLES * 1000 // normalized.sample_rate
    chunks: list[SpeechChunk] = []
    speech_start: int | None = None
    last_speech_end = 0
    for index, probability in enumerate(probabilities):
        if probability > SPEECH_START and speech_start is None:
            speech_start = index * step_ms
        elif probability < SPEECH_END and speech_start is not None:
            end = (index + 1) * step_ms
            if end - speech_start >= MIN_SPEECH_MS:
                if speech_start - last_speech_end < MIN_SILENCE_MS and chunks:
                    previous = chunks.pop()
                    speech_start = previous.start_ms
                chunks.append(SpeechChunk(start_ms=speech_start, end_ms=end))
                last_speech_end = end
            speech_start = None
    if speech_start is not None:
        end = len(samples) * 1000 // normalized.sample_rate
        if end - speech_start >= MIN_SPEECH_MS:
            chunks.append(SpeechChunk(start_ms=speech_start, end_ms=end))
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
