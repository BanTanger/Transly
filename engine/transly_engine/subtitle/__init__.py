"""Subtitle capability: parse, align, reflow, QA and srt/ass/vtt export.

The public surface is deliberately small. Product entries call
:func:`parse_local_srt` (the local file whitelist) or :func:`parse_document`
(platform subtitles and container text tracks); the pipeline route calls
:func:`segment_candidates`. Nothing here reads a file except
:func:`~.writers.write_export`, and nothing downloads or translates.
"""

from __future__ import annotations

from .align import AlignmentReport, CueSentence, align_cue, align_document
from .candidates import LOCATOR_PREFIX, segment_candidates
from .errors import SubtitleError, SubtitleQaError
from .model import (
    PRESETS,
    Cue,
    CueLine,
    CueSettings,
    SubtitleDocument,
    WordTiming,
    preset_for,
)
from .parse import (
    FORMATS,
    LOCAL_FORMATS,
    EntryPoint,
    decode_utf8,
    detect_format,
    parse_document,
    parse_local_srt,
)
from .qa import QaIssue, QaReport, check_document, require_valid
from .reflow import TargetCue, reflow_document, wrap_lines
from .writers import EXPORT_FORMATS, export_bytes, write_ass, write_export, write_srt, write_vtt

__all__ = [
    "AlignmentReport",
    "Cue",
    "CueLine",
    "CueSentence",
    "CueSettings",
    "EntryPoint",
    "EXPORT_FORMATS",
    "FORMATS",
    "LOCAL_FORMATS",
    "LOCATOR_PREFIX",
    "PRESETS",
    "QaIssue",
    "QaReport",
    "SubtitleDocument",
    "SubtitleError",
    "SubtitleQaError",
    "TargetCue",
    "WordTiming",
    "align_cue",
    "align_document",
    "check_document",
    "decode_utf8",
    "detect_format",
    "export_bytes",
    "parse_document",
    "parse_local_srt",
    "preset_for",
    "reflow_document",
    "require_valid",
    "segment_candidates",
    "wrap_lines",
    "write_ass",
    "write_export",
    "write_srt",
    "write_vtt",
]
