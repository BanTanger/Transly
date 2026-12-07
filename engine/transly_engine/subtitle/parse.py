"""Format detection and the five platform parsers plus TTML.

Every parser returns the same :class:`~.model.SubtitleDocument`. The local file
entry accepts only what the product whitelist allows (UTF-8 SRT); downloaded
platform subtitles and container text tracks go through the internal entry and
may use SRT, ASS, WebVTT, YouTube json3, YouTube srv3 or TTML.

Offsets stay honest: every display line records the scalar region of the request
text it was located in, so a sentence keeps a durable address even when the
format normalises markup away. Word tokens carry real times when the format
provides them (ASS karaoke, WebVTT inline stamps, json3/srv3 segments, TTML
spans) and offsets alone otherwise.
"""

from __future__ import annotations

import html
import json
import re
import xml.etree.ElementTree as ElementTree
from dataclasses import dataclass

from .errors import SubtitleError
from .model import Cue, CueLine, SubtitleDocument, WordTiming, tokens

__all__ = [
    "FORMATS",
    "LOCAL_FORMATS",
    "EntryPoint",
    "detect_format",
    "decode_utf8",
    "parse_document",
    "parse_local_srt",
]

FORMATS = ("srt", "ass", "vtt", "json3", "srv3", "ttml")
LOCAL_FORMATS = frozenset({"srt"})

_BOM = "\ufeff"


class EntryPoint:
    """Which product entry offered the document."""

    LOCAL = "local"
    INTERNAL = "internal"


@dataclass(frozen=True, slots=True)
class _Line:
    text: str
    start: int
    end: int


@dataclass(frozen=True, slots=True)
class _Chunk:
    """One timed piece of cue text in document order."""

    text: str
    start_ms: int
    end_ms: int


def decode_utf8(data: bytes, *, entry_point: str = EntryPoint.INTERNAL) -> str:
    """Decode a subtitle file as UTF-8 and locate a bad byte's cue entry.

    One leading BOM is removed and nothing else, so the parser sees exactly the
    product text. A decoding failure names the blank-line separated block the
    byte falls in; for SRT that is the cue number the user sees.
    """

    if not isinstance(data, (bytes, bytearray)):
        raise SubtitleError("subtitle.encoding", "expected bytes")
    raw = bytes(data)
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as error:
        entry = _entry_at(raw, error.start) if entry_point == EntryPoint.LOCAL else None
        raise SubtitleError(
            "subtitle.encoding",
            f"invalid UTF-8 at byte {error.start}",
            entry=entry,
        ) from None
    return text[1:] if text.startswith(_BOM) else text


def parse_local_srt(data: bytes) -> SubtitleDocument:
    """The local file entry: UTF-8 SRT only, with entry-level diagnostics."""

    text = decode_utf8(data, entry_point=EntryPoint.LOCAL)
    return parse_document(text, entry_point=EntryPoint.LOCAL)


def parse_document(
    text: str,
    *,
    source_language: str | None = None,
    entry_point: str = EntryPoint.INTERNAL,
) -> SubtitleDocument:
    """Parse a subtitle document from its decoded text."""

    if not isinstance(text, str):
        raise SubtitleError("subtitle.unsupported_format", "expected decoded text")
    head = text[1:] if text.startswith(_BOM) else text
    if not head.strip():
        raise SubtitleError("subtitle.empty", "the document has no cue")
    fmt = detect_format(head)
    if entry_point == EntryPoint.LOCAL and fmt not in LOCAL_FORMATS:
        raise SubtitleError(
            "subtitle.local_entry",
            f"the local entry accepts UTF-8 SRT, not {fmt}",
        )
    # The raw text keeps its BOM so scalar offsets address the request text the
    # caller holds; the line scanner skips the BOM on the first line.
    document = _parse_by_format(text, fmt)
    if not document.cues:
        raise SubtitleError("subtitle.empty", "the document has no cue")
    if source_language is None:
        return document
    return SubtitleDocument(
        format=document.format,
        track_key=document.track_key,
        cues=document.cues,
        source_language=source_language,
        text=document.text,
    )


def detect_format(text: str) -> str:
    """Name the document format from its own markers, never from a file suffix."""

    body = text[1:] if text.startswith(_BOM) else text
    head = body.lstrip()
    if head.startswith("WEBVTT"):
        return "vtt"
    if "[Events]" in body or "[Script Info]" in body or re.search(
        r"^\s*Dialogue\s*:", body, re.MULTILINE
    ):
        return "ass"
    if head.startswith("{") or head.startswith("["):
        try:
            payload = json.loads(body)
        except ValueError:
            payload = None
        if isinstance(payload, dict) and ("events" in payload or "wireMagic" in payload):
            return "json3"
    lowered = body[:4096].lower()
    if "<transcript" in lowered:
        return "srv3"
    if (
        head.startswith("<?xml")
        or "<tt" in lowered
        or "<timedtext" in lowered
        or "www.w3.org/ns/ttml" in lowered
    ):
        return "ttml"
    if re.search(r"\d{1,2}:\d{2}:\d{2}[,.]\d{1,3}\s*-->", body):
        return "srt"
    raise SubtitleError("subtitle.unsupported_format", "no subtitle format matched")


def _parse_by_format(text: str, fmt: str) -> SubtitleDocument:
    if fmt == "srt":
        return _parse_srt(text)
    if fmt == "vtt":
        return _parse_vtt(text)
    if fmt == "ass":
        return _parse_ass(text)
    if fmt == "json3":
        return _parse_json3(text)
    if fmt == "srv3":
        return _parse_srv3(text)
    if fmt == "ttml":
        return _parse_ttml(text)
    raise SubtitleError("subtitle.unsupported_format", f"no parser for {fmt}")


# --------------------------------------------------------------------------
# shared helpers


def _lines(text: str) -> list[_Line]:
    """Split into lines while keeping each line's scalar offsets."""

    result: list[_Line] = []
    index = 0
    length = len(text)
    while index < length:
        newline = text.find("\n", index)
        end = length if newline < 0 else newline
        raw = text[index:end]
        text_end = end
        if raw.endswith("\r"):
            raw = raw[:-1]
            text_end -= 1
        line_start = index
        if not result and raw.startswith(_BOM):
            raw = raw[1:]
            line_start += 1
        result.append(_Line(text=raw, start=line_start, end=text_end))
        index = length if newline < 0 else newline + 1
    return result


_SRT_TIME = re.compile(r"(\d{1,3}):(\d{2}):(\d{2})[,.](\d{1,3})")
_ASS_TIME = re.compile(r"(\d{1,3}):(\d{2}):(\d{2})[.:](\d{1,3})")
_VTT_TIME = re.compile(r"(?:(\d{2,}):)?(\d{2}):(\d{2})[.,](\d{3})")


def _millis(hours: str | None, minutes: str, seconds: str, fraction: str) -> int:
    scale = 10 ** (3 - len(fraction))
    return (
        int(hours or 0) * 3_600_000
        + int(minutes) * 60_000
        + int(seconds) * 1_000
        + int(fraction) * scale
    )


def _entry_at(data: bytes, offset: int) -> int:
    """One-based block number that contains ``offset`` (SRT: the cue number)."""

    prefix = data[:offset].decode("latin-1").replace("\r\n", "\n")
    return len(re.findall(r"\n[ \t]*\n", prefix)) + 1


def _check_time(start: int, end: int, entry: int) -> None:
    if start < 0 or end < 0:
        raise SubtitleError("subtitle.entry.invalid_time", "negative time", entry=entry)
    if end <= start:
        raise SubtitleError(
            "subtitle.entry.invalid_time",
            f"end {end}ms is not after start {start}ms",
            entry=entry,
        )


def _locate(
    document: str,
    needle: str,
    cursor: int,
    *,
    escaped: bool = False,
    line_break: str | None = None,
) -> tuple[int, int]:
    """Find ``needle`` at or after ``cursor``; never move backwards.

    Formats normalise line breaks, so the caller can name the raw form they use
    (ASS stores ``\\N``). JSON and XML text is escaped differently, hence the
    two probes.
    """

    if not needle:
        return cursor, cursor
    if line_break is not None:
        needle = needle.replace("\n", line_break)
    probe = needle
    if escaped:
        probe = json.dumps(needle, ensure_ascii=False)[1:-1]
        if document.find(probe, cursor) < 0:
            probe = html.escape(needle, quote=False)
    at = document.find(probe, cursor)
    if at < 0:
        at = document.find(probe)
    if at < 0:
        return cursor, cursor
    return at, at + len(probe)


def _place_lines(
    document: str,
    lines: list[str],
    cursor: int,
    *,
    escaped: bool = False,
) -> tuple[tuple[CueLine, ...], int]:
    placed: list[CueLine] = []
    for line in lines:
        start, end = cursor, cursor
        if line.strip():
            start, end = _locate(document, line, cursor, escaped=escaped)
            cursor = end
        placed.append(CueLine(line, start, end))
    return tuple(placed), cursor


def _cue(
    ordinal: int,
    start_ms: int,
    end_ms: int,
    lines: tuple[CueLine, ...],
    chunks: list[_Chunk],
    *,
    document: str = "",
    cursor: int = 0,
    escaped: bool = False,
    line_break: str | None = None,
    speaker: str | None = None,
    index_label: str = "",
) -> Cue:
    text = "\n".join(line.text for line in lines)
    words = _timed_words(text, chunks)
    if document and chunks:
        lines = _chunk_lines(
            document, text, lines, chunks, cursor, escaped, line_break
        )
    return Cue(
        ordinal=ordinal,
        start_ms=start_ms,
        end_ms=end_ms,
        lines=lines,
        words=words,
        speaker=speaker,
        index_label=index_label,
    )


def _chunk_lines(
    document: str,
    text: str,
    lines: tuple[CueLine, ...],
    chunks: list[_Chunk],
    cursor: int,
    escaped: bool,
    line_break: str | None,
) -> tuple[CueLine, ...]:
    """Place display lines on the raw regions their timed chunks were found in."""

    positions: list[tuple[int, int, int, int]] = []
    offset = 0
    for chunk in chunks:
        if not chunk.text:
            continue
        at = text.find(chunk.text, offset)
        if at < 0:
            at = offset
        offset = at + len(chunk.text)
        start, end = _locate(
            document, chunk.text, cursor, escaped=escaped, line_break=line_break
        )
        cursor = max(cursor, end)
        positions.append((at, at + len(chunk.text), start, end))
    if not positions:
        return lines
    placed: list[CueLine] = []
    line_start = 0
    for line in lines:
        line_end = line_start + len(line.text)
        covered = [
            (start, end)
            for begin, finish, start, end in positions
            if begin < line_end and finish > line_start
        ]
        if covered:
            placed.append(CueLine(line.text, covered[0][0], covered[-1][1]))
        else:
            placed.append(line)
        line_start = line_end + 1
    return tuple(placed)


def _timed_words(text: str, chunks: list[_Chunk]) -> tuple[WordTiming, ...]:
    """Give every token the time of the chunk that contains it."""

    token_list = tokens(text)
    if not chunks:
        return tuple(WordTiming(token, offset) for token, offset, _ in token_list)
    ranges: list[tuple[int, int, int, int]] = []
    cursor = 0
    for chunk in chunks:
        if not chunk.text:
            continue
        at = text.find(chunk.text, cursor)
        if at < 0:
            at = cursor
        ranges.append((at, at + len(chunk.text), chunk.start_ms, chunk.end_ms))
        cursor = at + len(chunk.text)
    result: list[WordTiming] = []
    for token, offset, _end in token_list:
        match = next(
            ((start, end) for begin, finish, start, end in ranges if begin <= offset < finish),
            None,
        )
        if match is None:
            result.append(WordTiming(token, offset))
        else:
            result.append(WordTiming(token, offset, match[0], match[1]))
    return tuple(result)


def _strip_srt_markup(text: str) -> str:
    text = re.sub(r"<[^>]*>", "", text)
    text = re.sub(r"\{\\[^}]*\}", "", text)
    return html.unescape(text)


# --------------------------------------------------------------------------
# SRT


def _parse_srt(text: str) -> SubtitleDocument:
    lines = _lines(text)
    cues: list[Cue] = []
    index = 0
    while index < len(lines):
        line = lines[index]
        if not line.text.strip():
            index += 1
            continue
        entry = len(cues) + 1
        index_label = ""
        if line.text.strip().isdigit():
            index_label = line.text.strip()
            index += 1
            if index >= len(lines):
                raise SubtitleError(
                    "subtitle.entry.malformed", "index without a timestamp", entry=entry
                )
            line = lines[index]
        matches = _SRT_TIME.findall(line.text)
        if len(matches) < 2 or "-->" not in line.text:
            raise SubtitleError(
                "subtitle.entry.malformed", "expected a timestamp line", entry=entry
            )
        start = _millis(*matches[0])
        end = _millis(*matches[1])
        _check_time(start, end, entry)
        index += 1
        placed: list[CueLine] = []
        while index < len(lines) and lines[index].text.strip():
            placed.append(
                CueLine(
                    _strip_srt_markup(lines[index].text),
                    lines[index].start,
                    lines[index].end,
                )
            )
            index += 1
        if not placed or not any(line.text.strip() for line in placed):
            raise SubtitleError("subtitle.entry.empty", "cue has no text", entry=entry)
        cues.append(
            _cue(
                len(cues),
                start,
                end,
                tuple(placed),
                [],
                index_label=index_label,
            )
        )
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no cue")
    return SubtitleDocument(format="srt", track_key="srt", cues=tuple(cues), text=text)


# --------------------------------------------------------------------------
# WebVTT

_VTT_TAG = re.compile(r"<([^>]*)>")


def _parse_vtt(text: str) -> SubtitleDocument:
    lines = _lines(text)
    cues: list[Cue] = []
    index = 0
    seen_header = False
    while index < len(lines):
        raw = lines[index].text
        if not seen_header:
            if raw.strip().startswith("WEBVTT"):
                seen_header = True
                index += 1
                while index < len(lines) and lines[index].text.strip():
                    index += 1
                continue
            if raw.strip():
                raise SubtitleError("subtitle.entry.malformed", "missing WEBVTT header")
            index += 1
            continue
        if not raw.strip():
            index += 1
            continue
        if raw.lstrip().startswith(("NOTE", "STYLE", "REGION")):
            while index < len(lines) and lines[index].text.strip():
                index += 1
            continue
        entry = len(cues) + 1
        index_label = ""
        timing_line = lines[index]
        if "-->" not in raw and index + 1 < len(lines):
            index_label = raw.strip()
            index += 1
            timing_line = lines[index]
        matches = _VTT_TIME.findall(timing_line.text)
        if len(matches) < 2 or "-->" not in timing_line.text:
            raise SubtitleError(
                "subtitle.entry.malformed", "expected a cue timing line", entry=entry
            )
        start = _millis(*matches[0])
        end = _millis(*matches[1])
        _check_time(start, end, entry)
        index += 1
        display: list[str] = []
        chunks: list[_Chunk] = []
        speaker: str | None = None
        while index < len(lines) and lines[index].text.strip():
            current, current_speaker, line_chunks = _vtt_line(lines[index].text, start, end)
            if current_speaker is not None:
                speaker = current_speaker
            display.append(current)
            chunks.extend(line_chunks)
            index += 1
        if not display or not any(line.strip() for line in display):
            raise SubtitleError("subtitle.entry.empty", "cue has no text", entry=entry)
        placed, _ = _place_lines(text, display, timing_line.end)
        cues.append(
            _cue(
                len(cues),
                start,
                end,
                placed,
                chunks,
                document=text,
                cursor=timing_line.end,
                escaped=True,
                speaker=speaker,
                index_label=index_label,
            )
        )
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no cue")
    return SubtitleDocument(format="vtt", track_key="vtt", cues=tuple(cues), text=text)


def _vtt_line(
    raw: str, start_ms: int, end_ms: int
) -> tuple[str, str | None, list[_Chunk]]:
    """Strip WebVTT tags, keeping voice names and inline word timestamps."""

    pieces: list[tuple[str, int | None]] = []
    speaker: str | None = None
    cursor = 0
    for match in _VTT_TAG.finditer(raw):
        if match.start() > cursor:
            pieces.append((raw[cursor : match.start()], None))
        inner = match.group(1).strip()
        cursor = match.end()
        stamp = _VTT_TIME.fullmatch(inner)
        if stamp:
            pieces.append(("", _millis(*stamp.groups())))
        elif inner.startswith("v "):
            speaker = inner[2:].strip() or None
    if cursor < len(raw):
        pieces.append((raw[cursor:], None))
    chunks: list[_Chunk] = []
    pending: int | None = None
    for body, stamp in pieces:
        if stamp is not None:
            pending = stamp
            continue
        if not body:
            continue
        chunks.append(_Chunk(body, start_ms + (pending or 0), end_ms))
    for index in range(len(chunks) - 1):
        current = chunks[index]
        chunks[index] = _Chunk(current.text, current.start_ms, chunks[index + 1].start_ms)
    return "".join(body for body, _ in pieces), speaker, chunks


# --------------------------------------------------------------------------
# ASS


def _parse_ass(text: str) -> SubtitleDocument:
    lines = _lines(text)
    in_events = False
    fields: list[str] | None = None
    cues: list[Cue] = []
    for line in lines:
        stripped = line.text.strip()
        if not stripped:
            continue
        if stripped.startswith("[") and stripped.endswith("]"):
            in_events = stripped.lower() == "[events]"
            continue
        if not in_events:
            continue
        if stripped.lower().startswith("format:"):
            fields = [part.strip().lower() for part in stripped.split(":", 1)[1].split(",")]
            continue
        if not stripped.lower().startswith("dialogue:"):
            continue
        if fields is None:
            raise SubtitleError("subtitle.entry.malformed", "Dialogue before Format")
        entry = len(cues) + 1
        values = stripped.split(":", 1)[1].split(",", len(fields) - 1)
        if len(values) != len(fields):
            raise SubtitleError(
                "subtitle.entry.malformed", "Dialogue field count mismatch", entry=entry
            )
        record = dict(zip(fields, values))
        try:
            start = _ass_time(record["start"])
            end = _ass_time(record["end"])
        except (KeyError, ValueError) as error:
            raise SubtitleError(
                "subtitle.entry.malformed", f"invalid ASS time ({error})", entry=entry
            ) from None
        _check_time(start, end, entry)
        speaker = (record.get("name") or "").strip() or None
        body = record.get("text", "")
        field_start = line.start + line.text.find(body) if body else line.start
        display, spans, chunks = _ass_text(body, field_start, start, end)
        if not display or not any(line.strip() for line in display):
            raise SubtitleError("subtitle.entry.empty", "cue has no text", entry=entry)
        placed = tuple(
            CueLine(text_line, raw_start, raw_end)
            for text_line, (raw_start, raw_end) in zip(display, spans)
        )
        cues.append(
            _cue(
                len(cues),
                start,
                end,
                placed,
                chunks,
                document=text,
                cursor=line.start,
                escaped=True,
                line_break="\\N",
                speaker=speaker,
                index_label=(record.get("style") or "").strip(),
            )
        )
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no dialogue event")
    return SubtitleDocument(format="ass", track_key="ass", cues=tuple(cues), text=text)


def _ass_time(value: str) -> int:
    match = _ASS_TIME.fullmatch(value.strip())
    if not match:
        raise ValueError(value)
    return _millis(*match.groups())


_ASS_TAG = re.compile(r"\{[^}]*\}")


def _ass_text(
    body: str, field_start: int, start_ms: int, end_ms: int
) -> tuple[list[str], list[tuple[int, int]], list[_Chunk]]:
    """Split a Dialogue text field into lines, raw spans and timed chunks.

    An ASS ``\\k`` tag times the run that follows it; ``\\N`` is a hard line
    break and ``\\n``/``\\h`` are soft ones. Override blocks are dropped from the
    visible text but keep their raw positions alive for the spans.
    """

    runs: list[tuple[str, int | None]] = []
    durations: list[int] = []
    buffer: list[str] = []
    index = 0
    length = len(body)
    while index < length:
        char = body[index]
        if char == "{":
            close = body.find("}", index)
            if close < 0:
                close = length - 1
            total = 0
            for karaoke in re.finditer(r"\\k([fo]?)(\d+)", body[index : close + 1]):
                total += int(karaoke.group(2)) * 10
            if total:
                if buffer:
                    runs.append(("".join(buffer), None))
                    buffer = []
                durations.append(total)
                runs.append(("\x00", total))
            index = close + 1
            continue
        if body.startswith("\\N", index):
            buffer.append("\n")
            index += 2
            continue
        if body.startswith("\\n", index) or body.startswith("\\h", index):
            buffer.append(" ")
            index += 2
            continue
        buffer.append(char)
        index += 1
    if buffer:
        runs.append(("".join(buffer), None))

    # Assign the karaoke clock in visible order: a duration marker opens the run
    # that follows it.
    chunks: list[_Chunk] = []
    clock = start_ms
    pending: int | None = None
    for text, duration in runs:
        if duration is not None:
            pending = duration
            continue
        if not text:
            continue
        if pending is not None:
            finish = min(clock + pending, end_ms)
            chunks.append(_Chunk(text, clock, finish))
            clock = finish
            pending = None
        else:
            chunks.append(_Chunk(text, clock, end_ms))
    for position in range(len(chunks) - 1):
        chunk = chunks[position]
        chunks[position] = _Chunk(chunk.text, chunk.start_ms, chunks[position + 1].start_ms)

    visible = "".join(
        text for text, duration in runs if duration is None
    ).replace("\\N", "\n")
    lines = visible.split("\n")
    spans: list[tuple[int, int]] = []
    raw_cursor = field_start
    for line in lines:
        if not line:
            spans.append((raw_cursor, raw_cursor))
            continue
        found = _locate(body, line, raw_cursor - field_start)
        start = field_start + found[0]
        finish = field_start + found[1]
        if finish <= start:
            start, finish = raw_cursor, raw_cursor + len(line)
        spans.append((start, finish))
        raw_cursor = finish
    return lines, spans, chunks


# --------------------------------------------------------------------------
# YouTube json3


def _parse_json3(text: str) -> SubtitleDocument:
    try:
        payload = json.loads(text)
    except ValueError as error:
        raise SubtitleError("subtitle.unsupported_format", "invalid json3") from error
    events = payload.get("events") if isinstance(payload, dict) else None
    if not isinstance(events, list):
        raise SubtitleError("subtitle.unsupported_format", "json3 without events")
    cues: list[Cue] = []
    cursor = 0
    for event in events:
        if not isinstance(event, dict):
            raise SubtitleError("subtitle.entry.malformed", "event is not an object")
        duration = event.get("dDurationMs")
        start_ms = event.get("tStartMs")
        segments = event.get("segs")
        if not isinstance(start_ms, int) or not isinstance(duration, int) or duration <= 0:
            continue
        if not isinstance(segments, list) or not segments:
            continue
        entry = len(cues) + 1
        joined: list[str] = []
        chunks: list[_Chunk] = []
        for segment in segments:
            if not isinstance(segment, dict):
                raise SubtitleError("subtitle.entry.malformed", "segment is not an object")
            body = segment.get("utf8")
            if not isinstance(body, str):
                continue
            offset = segment.get("tOffsetMs", 0)
            if not isinstance(offset, int):
                offset = 0
            joined.append(body)
            if body.strip():
                chunks.append(_Chunk(body, start_ms + offset, start_ms + duration))
        body = "".join(joined)
        if not body.strip():
            continue
        end_ms = start_ms + duration
        display = body.split("\n")
        placed, _ = _place_lines(text, display, cursor, escaped=True)
        cues.append(
            _cue(
                len(cues),
                start_ms,
                end_ms,
                placed,
                chunks,
                document=text,
                cursor=cursor,
                escaped=True,
            )
        )
        cursor = max(cursor, placed[-1].raw_end if placed else cursor)
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no timed event")
    return SubtitleDocument(format="json3", track_key="json3", cues=tuple(cues), text=text)


# --------------------------------------------------------------------------
# YouTube srv3


def _parse_srv3(text: str) -> SubtitleDocument:
    root = _xml_root(text)
    cues: list[Cue] = []
    cursor = 0
    for node in root.iter():
        if _local(node.tag) != "text":
            continue
        entry = len(cues) + 1
        start_raw = node.attrib.get("start")
        duration_raw = node.attrib.get("dur")
        if start_raw is None or duration_raw is None:
            raise SubtitleError(
                "subtitle.entry.malformed", "srv3 <text> needs start and dur", entry=entry
            )
        start = _seconds(start_raw, entry)
        duration = _seconds(duration_raw, entry)
        if duration <= 0:
            raise SubtitleError("subtitle.entry.invalid_time", "non-positive dur", entry=entry)
        display, chunks = _srv3_text(node, start, start + duration)
        if not display or not any(line.strip() for line in display):
            continue
        placed, _ = _place_lines(text, display, cursor, escaped=True)
        cues.append(
            _cue(
                len(cues),
                start,
                start + duration,
                placed,
                chunks,
                document=text,
                cursor=cursor,
                escaped=True,
            )
        )
        cursor = max(cursor, placed[-1].raw_end if placed else cursor)
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no <text> event")
    return SubtitleDocument(format="srv3", track_key="srv3", cues=tuple(cues), text=text)


def _srv3_text(
    node: ElementTree.Element, start_ms: int, end_ms: int
) -> tuple[list[str], list[_Chunk]]:
    lines: list[list[str]] = [[]]
    chunks: list[_Chunk] = []

    def add(text: str, at: int) -> None:
        if not text:
            return
        lines[-1].append(text)
        if text.strip():
            chunks.append(_Chunk(text, at, end_ms))

    add(node.text or "", start_ms)
    for child in node:
        name = _local(child.tag)
        if name == "br":
            lines.append([])
            add(child.tail or "", start_ms)
            continue
        at = start_ms
        offset = child.attrib.get("t")
        if offset is not None:
            at = start_ms + int(round(float(offset) * 1000))
        add(child.text or "", at)
        add(child.tail or "", at)
    for index in range(len(chunks) - 1):
        current = chunks[index]
        chunks[index] = _Chunk(current.text, current.start_ms, chunks[index + 1].start_ms)
    return ["".join(parts) for parts in lines], chunks


# --------------------------------------------------------------------------
# TTML


def _parse_ttml(text: str) -> SubtitleDocument:
    root = _xml_root(text)
    cues: list[Cue] = []
    cursor = 0
    for node in root.iter():
        if _local(node.tag) != "p":
            continue
        entry = len(cues) + 1
        begin = node.attrib.get("begin")
        end = node.attrib.get("end")
        if begin is None or end is None:
            raise SubtitleError(
                "subtitle.entry.malformed", "TTML <p> needs begin and end", entry=entry
            )
        start = _ttml_time(begin, entry)
        finish = _ttml_time(end, entry)
        _check_time(start, finish, entry)
        display, chunks = _ttml_text(node, start, finish)
        if not display or not any(line.strip() for line in display):
            continue
        placed, _ = _place_lines(text, display, cursor, escaped=True)
        cues.append(
            _cue(
                len(cues),
                start,
                finish,
                placed,
                chunks,
                document=text,
                cursor=cursor,
                escaped=True,
                speaker=node.attrib.get("{http://www.w3.org/XML/1998/namespace}lang"),
                index_label=node.attrib.get("id", ""),
            )
        )
        cursor = max(cursor, placed[-1].raw_end if placed else cursor)
    if not cues:
        raise SubtitleError("subtitle.empty", "the document has no timed <p>")
    return SubtitleDocument(format="ttml", track_key="ttml", cues=tuple(cues), text=text)


def _ttml_text(
    node: ElementTree.Element, start_ms: int, end_ms: int
) -> tuple[list[str], list[_Chunk]]:
    lines: list[list[str]] = [[]]
    chunks: list[_Chunk] = []

    def span(node: ElementTree.Element) -> tuple[int, int]:
        begin = node.attrib.get("begin")
        finish = node.attrib.get("end")
        at = _ttml_time(begin, 1) if begin is not None else start_ms
        until = _ttml_time(finish, 1) if finish is not None else end_ms
        return at, until if until > at else end_ms

    def walk(element: ElementTree.Element) -> None:
        if element.text:
            lines[-1].append(element.text)
            if element.text.strip():
                chunks.append(_Chunk(element.text, *span(element)))
        for child in element:
            name = _local(child.tag)
            if name == "br":
                lines.append([])
            else:
                walk(child)
            if child.tail:
                lines[-1].append(child.tail)
                if child.tail.strip():
                    chunks.append(_Chunk(child.tail, *span(element)))

    walk(node)
    for index in range(len(chunks) - 1):
        current = chunks[index]
        chunks[index] = _Chunk(current.text, current.start_ms, chunks[index + 1].start_ms)
    return ["".join(parts) for parts in lines], chunks


# --------------------------------------------------------------------------
# time helpers


def _seconds(value: str, entry: int) -> int:
    try:
        return int(round(float(value) * 1000))
    except (TypeError, ValueError):
        raise SubtitleError(
            "subtitle.entry.malformed", f"invalid seconds {value!r}", entry=entry
        ) from None


_TTML_CLOCK = re.compile(r"(\d{2,}):(\d{2}):(\d{2})(?:[.,](\d{1,3}))?")
_TTML_OFFSET = re.compile(r"(\d+(?:\.\d+)?)(h|m|s|ms)?")


def _ttml_time(value: str, entry: int) -> int:
    clock = _TTML_CLOCK.fullmatch(value.strip())
    if clock:
        hours, minutes, seconds, fraction = clock.groups()
        return _millis(hours, minutes, seconds, fraction or "0")
    offset = _TTML_OFFSET.fullmatch(value.strip())
    if offset:
        amount = float(offset.group(1))
        unit = offset.group(2) or "s"
        scale = {"h": 3_600_000, "m": 60_000, "s": 1_000, "ms": 1}[unit]
        return int(round(amount * scale))
    raise SubtitleError("subtitle.entry.malformed", f"invalid time {value!r}", entry=entry)


def _xml_root(text: str) -> ElementTree.Element:
    try:
        return ElementTree.fromstring(text)
    except ElementTree.ParseError as error:
        raise SubtitleError("subtitle.entry.malformed", f"invalid XML: {error}") from None


def _local(tag: str) -> str:
    return tag.rsplit("}", 1)[-1].lower()
