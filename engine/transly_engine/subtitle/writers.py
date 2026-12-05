"""SRT, ASS and WebVTT writers.

Every writer is pure: it takes cues and returns bytes. ``export_bytes`` runs the
QA gates first and refuses a bad document, and ``write_export`` computes the
bytes before it touches the filesystem, so a gate failure never leaves a partial
or plausible-looking file behind.

Text is written exactly as laid out. The writers never shorten a line, drop a
cue or collapse a second display line to make a limit pass.
"""

from __future__ import annotations

import os
from pathlib import Path
from tempfile import NamedTemporaryFile
from typing import Iterable, Sequence

from .errors import SubtitleError
from .model import CueSettings
from .qa import require_valid

__all__ = [
    "EXPORT_FORMATS",
    "export_bytes",
    "write_ass",
    "write_export",
    "write_srt",
    "write_vtt",
]

EXPORT_FORMATS = ("srt", "ass", "vtt")


def export_bytes(cues: Iterable[object], fmt: str, settings: CueSettings) -> bytes:
    """Render cues as ``fmt`` bytes after the hard QA gates pass."""

    materialised = tuple(cues)
    if fmt not in EXPORT_FORMATS:
        raise SubtitleError("subtitle.unsupported_format", f"cannot export {fmt}")
    _validate(materialised)
    require_valid(materialised, settings)
    if fmt == "srt":
        return write_srt(materialised)
    if fmt == "ass":
        return write_ass(materialised)
    return write_vtt(materialised)


def write_export(path: Path, cues: Iterable[object], fmt: str, settings: CueSettings) -> Path:
    """Render and atomically replace ``path``; nothing is written on a QA failure."""

    payload = export_bytes(cues, fmt, settings)
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(
        dir=path.parent, prefix=f".{path.name}.", suffix=".part", delete=False
    ) as handle:
        handle.write(payload)
        handle.flush()
        os.fsync(handle.fileno())
        temporary = Path(handle.name)
    os.replace(temporary, path)
    return path


def _lines(cue: object) -> tuple[str, ...]:
    return tuple(str(getattr(line, "text", line)) for line in getattr(cue, "lines"))


def _validate(cues: Sequence[object]) -> None:
    for ordinal, cue in enumerate(cues):
        start = int(getattr(cue, "start_ms"))
        end = int(getattr(cue, "end_ms"))
        if end <= start or start < 0:
            raise SubtitleError(
                "subtitle.qa.invalid_time",
                f"cue {ordinal} spans {start}..{end}",
                entry=ordinal + 1,
            )
        if not _lines(cue):
            raise SubtitleError("subtitle.qa.empty", "cue has no line", entry=ordinal + 1)


def _clock(milliseconds: int, separator: str) -> str:
    hours, remainder = divmod(milliseconds, 3_600_000)
    minutes, remainder = divmod(remainder, 60_000)
    seconds, millis = divmod(remainder, 1_000)
    return f"{hours:02d}:{minutes:02d}:{seconds:02d}{separator}{millis:03d}"


def write_srt(cues: Sequence[object]) -> bytes:
    blocks: list[str] = []
    for ordinal, cue in enumerate(cues, start=1):
        start = _clock(int(getattr(cue, "start_ms")), ",")
        end = _clock(int(getattr(cue, "end_ms")), ",")
        blocks.append(f"{ordinal}\n{start} --> {end}\n" + "\n".join(_lines(cue)))
    return ("\n\n".join(blocks) + "\n").encode("utf-8")


def write_vtt(cues: Sequence[object]) -> bytes:
    blocks: list[str] = ["WEBVTT"]
    for ordinal, cue in enumerate(cues, start=1):
        start = _clock(int(getattr(cue, "start_ms")), ".")
        end = _clock(int(getattr(cue, "end_ms")), ".")
        # WebVTT cue text cannot contain the arrow sequence; the entity keeps
        # the visible characters, only the bytes differ.
        body = "\n".join(line.replace("-->", "--&gt;") for line in _lines(cue))
        blocks.append(f"{ordinal}\n{start} --> {end}\n{body}")
    return ("\n\n".join(blocks) + "\n").encode("utf-8")


_ASS_HEADER = """[Script Info]
; Transly subtitle export
ScriptType: v4.00+
WrapStyle: 2
ScaledBorderAndShadow: yes
PlayResX: 1920
PlayResY: 1080

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"""


def write_ass(cues: Sequence[object]) -> bytes:
    events: list[str] = [_ASS_HEADER]
    for cue in cues:
        start = _ass_clock(int(getattr(cue, "start_ms")))
        end = _ass_clock(int(getattr(cue, "end_ms")))
        text = "\\N".join(_ass_escape(line) for line in _lines(cue))
        events.append(f"Dialogue: 0,{start},{end},Default,,0,0,0,,{text}")
    return ("\n".join(events) + "\n").encode("utf-8")


def _ass_clock(milliseconds: int) -> str:
    centiseconds = milliseconds // 10
    hours, remainder = divmod(centiseconds, 360_000)
    minutes, remainder = divmod(remainder, 6_000)
    seconds, centis = divmod(remainder, 100)
    return f"{hours}:{minutes:02d}:{seconds:02d}.{centis:02d}"


def _ass_escape(line: str) -> str:
    return line.replace("\\", "\\\\").replace("{", "\\{").replace("}", "\\}")
