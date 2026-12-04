"""Deterministic sentence segmentation for the text capture pipeline.

The frozen `SegmentUnit` payload carries one source block; the `segment` stage
splits it into sentences. Every candidate names a durable address in the request
text:

- ``source_start`` / ``source_end`` are Unicode scalar (Python code point)
  offsets into the request text, half-open ``[start, end)``;
- ``origin_locator`` is ``text:<start>-<end>``, so two identical lines keep
  distinct locators and never collapse into one Segment;
- ``source_text`` is the exact slice ``source_text[start:end]``. Punctuation and
  any newline inside a sentence are preserved, never normalised or replaced.

Rules, applied left to right:

1. A run of sentence terminators (``.!?。！？…`` and the inverted/interrobang
   variants) followed by closing quotes or brackets ends a sentence.
2. A dot between two alphanumerics is not a boundary (``3.14``, ``U.S.``); the
   final dot of an abbreviation still ends a sentence when followed by space.
3. A blank line (two or more line breaks separated only by spaces/tabs) ends a
   sentence. A single newline stays inside the sentence so hard-wrapped text is
   not rewritten.
4. Leading whitespace is skipped; trailing whitespace of a candidate is trimmed.
   Text that is not part of a candidate is only boundary whitespace.

The result is deterministic for a given text and version, so retranslation and
restart produce the same locators.
"""

from __future__ import annotations

from dataclasses import dataclass

__all__ = ["Sentence", "SegmentationError", "split_sentences", "LOCATOR_PREFIX"]

LOCATOR_PREFIX = "text"

_TERMINATORS = frozenset(".!?。！？…‼⁇⁈⁉")
_CLOSERS = frozenset("\"'”’»›」』】〕）)]}］｝〉》")
_LINE_BREAKS = frozenset("\r\n")
_INLINE_SPACE = frozenset(" \t\f\v")


class SegmentationError(ValueError):
    """The source text cannot produce at least one valid Segment candidate."""


@dataclass(frozen=True, slots=True)
class Sentence:
    """One sentence and its durable address inside the request text."""

    text: str
    start: int
    end: int

    @property
    def locator(self) -> str:
        return f"{LOCATOR_PREFIX}:{self.start}-{self.end}"

    def as_candidate(self) -> dict[str, object]:
        return {
            "source_text": self.text,
            "origin_locator": self.locator,
            "source_start": self.start,
            "source_end": self.end,
        }


def split_sentences(source_text: str) -> tuple[Sentence, ...]:
    """Split one source block into ordered, disjoint sentence candidates."""

    if not isinstance(source_text, str):
        raise SegmentationError("source text must be a string")
    length = len(source_text)
    sentences: list[Sentence] = []
    start = _skip_leading_space(source_text, 0, length)
    cursor = start
    while cursor < length:
        char = source_text[cursor]
        if char in _TERMINATORS:
            end = _terminator_end(source_text, cursor, length)
            if _ends_sentence(source_text, cursor, end, length):
                _append(source_text, start, end, sentences)
                start = _skip_leading_space(source_text, end, length)
                cursor = start
                continue
            cursor = end
            continue
        if char in _LINE_BREAKS:
            end = _blank_line_end(source_text, cursor, length)
            if end is not None:
                _append(source_text, start, cursor, sentences)
                start = _skip_leading_space(source_text, end, length)
                cursor = start
                continue
        cursor += 1
    _append(source_text, start, length, sentences)
    if not sentences:
        raise SegmentationError("source text contains no translatable sentence")
    return tuple(sentences)


def _skip_leading_space(text: str, index: int, length: int) -> int:
    while index < length and text[index].isspace():
        index += 1
    return index


def _terminator_end(text: str, index: int, length: int) -> int:
    """Consume the terminator run and any closing quote/bracket after it."""

    end = index + 1
    while end < length and text[end] in _TERMINATORS:
        end += 1
    while end < length and text[end] in _CLOSERS:
        end += 1
    return end


def _ends_sentence(text: str, index: int, end: int, length: int) -> bool:
    if text[index] != ".":
        return True
    previous = text[index - 1] if index > 0 else ""
    following = text[end] if end < length else ""
    return not (previous.isalnum() and following.isalnum())


def _blank_line_end(text: str, index: int, length: int) -> int | None:
    """Return the index after a blank-line run, or ``None`` for a single break."""

    cursor = index
    breaks = 0
    while cursor < length:
        char = text[cursor]
        if char in _LINE_BREAKS:
            breaks += 1
            cursor += 1
            continue
        if char in _INLINE_SPACE:
            cursor += 1
            continue
        break
    return cursor if breaks >= 2 else None


def _append(
    text: str,
    start: int,
    end: int,
    sentences: list[Sentence],
) -> None:
    while end > start and text[end - 1].isspace():
        end -= 1
    if end <= start:
        return
    sentences.append(Sentence(text=text[start:end], start=start, end=end))
