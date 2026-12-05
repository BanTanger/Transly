"""Bilingual and single-language reflow.

Reflow turns one source document plus one translation per aligned sentence into
target cues. It never truncates: when a translation does not fit two display
lines it becomes several cues, each carrying a contiguous piece of the text and a
proportional slice of the source time. Bilingual mode pairs a source piece with
its target piece on at most two lines.

QA is a separate gate (:mod:`.qa`) so a caller can inspect issues before it
decides to retry; this module only lays text out.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Mapping

from .align import align_document
from .errors import SubtitleError
from .model import CueSettings, SubtitleDocument, tokens

__all__ = ["TargetCue", "reflow_document", "wrap_lines"]


@dataclass(frozen=True, slots=True)
class TargetCue:
    """One output cue with its source address."""

    start_ms: int
    end_ms: int
    lines: tuple[str, ...]
    source_ordinal: int
    source_start: int
    source_end: int


def reflow_document(
    document: SubtitleDocument,
    *,
    translations: Mapping[str, str],
    settings: CueSettings,
) -> tuple[TargetCue, ...]:
    """Lay out one target cue set from the selected translation of each sentence."""

    report = align_document(document)
    cues: list[TargetCue] = []
    for cue in document.cues:
        positions = report.cue_to_sentences[cue.ordinal]
        if not positions:
            continue
        sentences = [report.sentences[position] for position in positions]
        span = _allocate(
            cue.start_ms,
            cue.end_ms,
            [max(1, len(sentence.text)) for sentence in sentences],
        )
        for sentence, (start, end) in zip(sentences, span):
            target = translations.get(sentence.key)
            if target is None:
                raise SubtitleError(
                    "subtitle.reflow.missing_translation",
                    f"no translation for {sentence.key}",
                    entry=cue.ordinal + 1,
                )
            target = target.strip()
            if not target:
                raise SubtitleError(
                    "subtitle.reflow.empty_translation",
                    f"empty translation for {sentence.key}",
                    entry=cue.ordinal + 1,
                )
            if settings.bilingual:
                source_pieces = _pieces(sentence.text, settings.max_line_chars, 1)
                target_pieces = _pieces(target, settings.max_line_chars, 1)
                count = max(len(source_pieces), len(target_pieces))
                pairs: list[tuple[str, ...]] = []
                for index in range(count):
                    lines = []
                    if index < len(source_pieces):
                        lines.append(source_pieces[index][0])
                    if index < len(target_pieces):
                        lines.append(target_pieces[index][0])
                    pairs.append(tuple(lines))
                weights = [max(1, len("".join(pair))) for pair in pairs]
                layout = _allocate(start, end, weights)
                for lines, (slot_start, slot_end) in zip(pairs, layout):
                    cues.append(
                        TargetCue(
                            start_ms=slot_start,
                            end_ms=slot_end,
                            lines=lines,
                            source_ordinal=cue.ordinal,
                            source_start=sentence.raw_start,
                            source_end=sentence.raw_end,
                        )
                    )
                continue
            pieces = _pieces(target, settings.max_line_chars, 2)
            weights = [max(1, len("".join(lines))) for _, lines in pieces]
            layout = _allocate(start, end, weights)
            for (_, lines), (slot_start, slot_end) in zip(pieces, layout):
                cues.append(
                    TargetCue(
                        start_ms=slot_start,
                        end_ms=slot_end,
                        lines=lines,
                        source_ordinal=cue.ordinal,
                        source_start=sentence.raw_start,
                        source_end=sentence.raw_end,
                    )
                )
    return tuple(cues)


def wrap_lines(text: str, limit: int) -> tuple[str, ...]:
    """Wrap text into lines no longer than ``limit`` characters.

    A token wider than the limit is split by characters, never dropped. Line
    text is an exact slice of ``text`` between the first and last token of the
    line, so internal punctuation and spacing survive.
    """

    if limit <= 0:
        return (text,)
    words = tokens(text)
    if not words:
        return ()
    lines: list[list[tuple[str, int, int]]] = [[]]
    width = 0
    for token, start, end in words:
        token_width = end - start
        if token_width > limit:
            if lines[-1]:
                lines.append([])
            chunk_start = start
            while chunk_start < end:
                chunk_end = min(chunk_start + limit, end)
                lines.append([(text[chunk_start:chunk_end], chunk_start, chunk_end)])
                chunk_start = chunk_end
            lines.append([])
            width = 0
            continue
        if lines[-1] and width + 1 + token_width > limit:
            lines.append([])
            width = 0
        if lines[-1]:
            width += 1 + token_width
        else:
            width = token_width
        lines[-1].append((token, start, end))
    if lines and not lines[-1]:
        lines.pop()
    result: list[str] = []
    for line in lines:
        if not line:
            continue
        result.append(text[line[0][1] : line[-1][2]])
    return tuple(result)


def _pieces(text: str, limit: int, lines_per_piece: int) -> list[tuple[str, tuple[str, ...]]]:
    lines = wrap_lines(text, limit)
    if not lines:
        return []
    pieces: list[tuple[str, tuple[str, ...]]] = []
    for start in range(0, len(lines), lines_per_piece):
        group = lines[start : start + lines_per_piece]
        pieces.append(("\n".join(group), tuple(group)))
    return pieces


def _allocate(start: int, end: int, weights: list[int]) -> list[tuple[int, int]]:
    """Split ``[start, end)`` proportionally, always making progress."""

    count = len(weights)
    if count == 0:
        return []
    if end <= start:
        end = start + 1
    if count == 1:
        return [(start, end)]
    total = sum(weights) or count
    result: list[tuple[int, int]] = []
    cursor = start
    accumulated = 0
    for index, weight in enumerate(weights):
        accumulated += weight
        if index == count - 1:
            slot_end = end
        else:
            slot_end = start + (end - start) * accumulated // total
            slot_end = max(slot_end, cursor + 1)
            slot_end = min(slot_end, end - (count - index - 1))
        result.append((cursor, slot_end))
        cursor = slot_end
    return result
