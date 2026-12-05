"""Cross-page sentence assembly.

Text blocks (one per line) arrive in reading order. This module tiles them into
sentences so a sentence that begins at the bottom of one page and ends at the top
of the next becomes a single ``PdfSegment`` with several blocks, each carrying a
disjoint ``[source_start, source_end)`` range into the segment's ``source_text``.
"""

from __future__ import annotations

import re
from dataclasses import replace

from .types import PdfSegment, PdfTextBlock

__all__ = ["assemble_segments", "split_sentences"]

# A sentence ends at a terminator followed by whitespace or the end of the
# stream. The terminator stays with its sentence.
_SENTENCE_END = re.compile(r"[.!?。！？…]+(?=\s|$)")


def split_sentences(text: str) -> list[tuple[str, int, int]]:
    """Split text into ``(sentence, start, end)`` spans.

    The start/end indices are Unicode-scalar offsets into ``text``; each span
    keeps its trailing terminator and the following whitespace is dropped.
    """

    spans: list[tuple[str, int, int]] = []
    position = 0
    for match in _SENTENCE_END.finditer(text):
        end = match.end()
        spans.append((text[position:end], position, end))
        position = end
        while position < len(text) and text[position].isspace():
            position += 1
    if position < len(text):
        spans.append((text[position:], position, len(text)))
    return spans


def assemble_segments(blocks: tuple[PdfTextBlock, ...]) -> tuple[PdfSegment, ...]:
    """Tile reading-ordered blocks into sentences, one segment per sentence.

    A cross-page sentence keeps one segment; its blocks span the page boundary
    and each block's source range is disjoint and monotonic.
    """

    if not blocks:
        return ()
    pieces: list[str] = []
    spans: list[tuple[int, int, PdfTextBlock]] = []
    cursor = 0
    for block in blocks:
        text = block.source_text
        if pieces:
            cursor += 1  # single space between lines
        start = cursor
        pieces.append(text)
        spans.append((start, start + len(text), block))
        cursor = start + len(text)
    full_text = " ".join(pieces)

    segments: list[PdfSegment] = []
    for ordinal, (sentence, sentence_start, sentence_end) in enumerate(
        split_sentences(full_text)
    ):
        segment_blocks: list[PdfTextBlock] = []
        for block_start, block_end, block in spans:
            overlap_start = max(block_start, sentence_start)
            overlap_end = min(block_end, sentence_end)
            if overlap_start < overlap_end:
                segment_blocks.append(
                    replace(
                        block,
                        source_start=overlap_start - sentence_start,
                        source_end=overlap_end - sentence_start,
                    )
                )
        if not segment_blocks:
            continue
        page_indices = sorted({block.page_index for block in segment_blocks})
        origin_key = f"pdf:pages:{':'.join(str(p) for p in page_indices)}:sentence:{ordinal}"
        segments.append(
            PdfSegment(
                source_text=sentence,
                blocks=tuple(segment_blocks),
                origin_key=origin_key,
            )
        )
    return tuple(segments)
