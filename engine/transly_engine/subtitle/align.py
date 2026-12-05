"""Cue to sentence alignment.

A cue can hold two sentences; a sentence never silently swallows the next cue.
:func:`align_cue` splits one cue with the deterministic sentence splitter, keeps
each sentence's scalar address inside the request text and rebases the cue's word
tokens onto the sentence, so a translation unit can still name the exact words it
covers.

The report keeps both directions of the one-to-many relation: a cue owns ordered
sentences, and every sentence names its cue. The reverse map is what a reflow
step needs to rebuild one target cue per source cue.
"""

from __future__ import annotations

from dataclasses import dataclass
from types import MappingProxyType
from typing import Mapping

from ..translate.segmentation import SegmentationError, split_sentences
from .errors import SubtitleError
from .model import Cue, SubtitleDocument, WordTiming

__all__ = ["AlignmentReport", "CueSentence", "align_cue", "align_document"]


@dataclass(frozen=True, slots=True)
class CueSentence:
    """One sentence inside one cue, with its durable addresses."""

    cue: Cue
    index: int
    text: str
    start: int
    end: int
    raw_start: int
    raw_end: int
    words: tuple[WordTiming, ...]

    @property
    def key(self) -> str:
        return f"{self.cue.key}:s{self.index}"

    @property
    def cue_ordinal(self) -> int:
        return self.cue.ordinal


@dataclass(frozen=True, slots=True)
class AlignmentReport:
    """Every sentence of a document plus the cue relation in both directions."""

    document: SubtitleDocument
    sentences: tuple[CueSentence, ...]
    cue_to_sentences: Mapping[int, tuple[int, ...]]
    sentence_to_cue: Mapping[int, int]

    def translation_targets(self) -> tuple[CueSentence, ...]:
        return self.sentences


def align_cue(cue: Cue) -> tuple[CueSentence, ...]:
    """Split one cue into sentences without leaving its own text."""

    text = cue.text
    try:
        parts = split_sentences(text)
    except SegmentationError as error:
        raise SubtitleError(
            "subtitle.entry.empty", f"cue has no sentence ({error})", entry=cue.ordinal + 1
        ) from None
    sentences: list[CueSentence] = []
    previous_raw = cue.lines[0].raw_start if cue.lines else 0
    for index, part in enumerate(parts):
        raw_start = cue.raw_offset(part.start)
        raw_end = cue.raw_offset(part.end)
        if raw_start < previous_raw:
            raw_start = previous_raw
        if raw_end <= raw_start:
            raw_end = raw_start + 1
        previous_raw = raw_end
        words = tuple(
            WordTiming(
                token.text,
                token.offset - part.start,
                token.start_ms,
                token.end_ms,
            )
            for token in cue.words
            if part.start <= token.offset < part.end
        )
        sentences.append(
            CueSentence(
                cue=cue,
                index=index,
                text=part.text,
                start=part.start,
                end=part.end,
                raw_start=raw_start,
                raw_end=raw_end,
                words=words,
            )
        )
    return tuple(sentences)


def align_document(document: SubtitleDocument) -> AlignmentReport:
    """Align every cue and keep document-wide sentence ordering."""

    sentences: list[CueSentence] = []
    cue_to_sentences: dict[int, tuple[int, ...]] = {}
    sentence_to_cue: dict[int, int] = {}
    for cue in document.cues:
        owned = align_cue(cue)
        positions: list[int] = []
        for sentence in owned:
            positions.append(len(sentences))
            sentence_to_cue[len(sentences)] = cue.ordinal
            sentences.append(sentence)
        cue_to_sentences[cue.ordinal] = tuple(positions)
    return AlignmentReport(
        document=document,
        sentences=tuple(sentences),
        cue_to_sentences=MappingProxyType(cue_to_sentences),
        sentence_to_cue=MappingProxyType(sentence_to_cue),
    )
