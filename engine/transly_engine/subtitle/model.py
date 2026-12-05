"""Cue model shared by every subtitle parser.

The model keeps what the product needs to rebuild a document without asking the
source again:

- cue times in integer milliseconds;
- one to two display lines per cue, each with the scalar region of the request
  text it came from;
- word tokens with their scalar offsets, and real word times for formats that
  carry them (ASS karaoke, WebVTT inline stamps, json3/srv3, TTML spans).

Formats differ in markup, not in identity: :meth:`Cue.key` is derived from the
track, the cue order and its times, so retranslation and restart address the same
source cue.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Iterable

__all__ = [
    "Cue",
    "CueLine",
    "CueSettings",
    "SubtitleDocument",
    "WordTiming",
    "PRESETS",
    "preset_for",
    "tokens",
]

# Hard gates from docs/design/17-eval.md §指标计算与硬门限: single-language
# Chinese allows 9 CPS and 16 characters per line, English 20 CPS and 42.
PRESETS: dict[str, tuple[float, int]] = {
    "zh": (9.0, 16),
    "zh-hans": (9.0, 16),
    "zh-hant": (9.0, 16),
    "ja": (9.0, 16),
    "en": (20.0, 42),
}
DEFAULT_CPS = 20.0
DEFAULT_LINE_CHARS = 42
DEFAULT_MIN_DURATION_MS = 834
DEFAULT_MAX_DURATION_MS = 7000


def preset_for(language: str | None) -> tuple[float, int]:
    """Return ``(cps_limit, max_line_chars)`` for a BCP47 language tag."""

    if not language:
        return DEFAULT_CPS, DEFAULT_LINE_CHARS
    tag = language.split("-", 1)[0].lower()
    return PRESETS.get(language.lower()) or PRESETS.get(tag) or (
        DEFAULT_CPS,
        DEFAULT_LINE_CHARS,
    )


@dataclass(frozen=True, slots=True)
class CueSettings:
    """Per-document reflow and QA limits."""

    language: str = "und"
    bilingual: bool = False
    cps_limit: float = DEFAULT_CPS
    max_line_chars: int = DEFAULT_LINE_CHARS
    min_duration_ms: int = DEFAULT_MIN_DURATION_MS
    max_duration_ms: int = DEFAULT_MAX_DURATION_MS
    gap_ms: int = 0

    @classmethod
    def for_language(
        cls,
        language: str,
        *,
        bilingual: bool = False,
        cps_limit: float | None = None,
        max_line_chars: int | None = None,
        min_duration_ms: int = DEFAULT_MIN_DURATION_MS,
        max_duration_ms: int = DEFAULT_MAX_DURATION_MS,
        gap_ms: int = 0,
    ) -> "CueSettings":
        default_cps, default_chars = preset_for(language)
        return cls(
            language=language,
            bilingual=bilingual,
            cps_limit=default_cps if cps_limit is None else cps_limit,
            max_line_chars=default_chars if max_line_chars is None else max_line_chars,
            min_duration_ms=min_duration_ms,
            max_duration_ms=max_duration_ms,
            gap_ms=gap_ms,
        )


@dataclass(frozen=True, slots=True)
class WordTiming:
    """One token inside a cue.

    ``offset`` is the scalar offset of the token inside the cue text (lines
    joined by ``\\n``). ``start_ms``/``end_ms`` are real times when the format
    carries them and ``None`` otherwise.
    """

    text: str
    offset: int
    start_ms: int | None = None
    end_ms: int | None = None


@dataclass(frozen=True, slots=True)
class CueLine:
    """One display line and the scalar region of the request text it covers."""

    text: str
    raw_start: int
    raw_end: int


@dataclass(frozen=True, slots=True)
class Cue:
    """One source cue.

    ``ordinal`` is the zero-based document order. ``index_label`` keeps the
    format's own number or identifier so a diagnostic can point at the entry the
    user sees.
    """

    ordinal: int
    start_ms: int
    end_ms: int
    lines: tuple[CueLine, ...]
    words: tuple[WordTiming, ...] = field(default_factory=tuple)
    speaker: str | None = None
    index_label: str = ""

    @property
    def text(self) -> str:
        return "\n".join(line.text for line in self.lines)

    @property
    def key(self) -> str:
        return f"{self.ordinal}:{self.start_ms}-{self.end_ms}"

    @property
    def duration_ms(self) -> int:
        return self.end_ms - self.start_ms

    def raw_offset(self, offset: int) -> int:
        """Map a scalar offset in :attr:`text` to the request text.

        Markup formats normalise their line text, so an offset inside a line maps
        to ``raw_start + offset`` clamped to the line's own raw region.
        """

        cursor = 0
        for index, line in enumerate(self.lines):
            end = cursor + len(line.text)
            if offset <= end or index == len(self.lines) - 1:
                inside = max(0, min(len(line.text), offset - cursor))
                return min(line.raw_start + inside, line.raw_end)
            cursor = end + 1  # the joined newline
        return self.lines[-1].raw_end if self.lines else 0


@dataclass(frozen=True, slots=True)
class SubtitleDocument:
    """A parsed document: format, track identity and ordered cues."""

    format: str
    track_key: str
    cues: tuple[Cue, ...]
    source_language: str | None = None
    text: str = ""

    @property
    def cue_count(self) -> int:
        return len(self.cues)


def tokens(text: str) -> tuple[tuple[str, int, int], ...]:
    """Split text into offset-addressed tokens.

    Whitespace separates tokens. A run of CJK ideographs, kana or hangul is also
    split per character, so a CJK line still has usable word-level offsets.
    Punctuation stays with the preceding token unless it is a CJK character.
    """

    result: list[tuple[str, int, int]] = []
    index = 0
    length = len(text)
    while index < length:
        char = text[index]
        if char.isspace():
            index += 1
            continue
        if _is_cjk(char) or _is_cjk_punctuation(char):
            result.append((char, index, index + 1))
            index += 1
            continue
        start = index
        while index < length and not text[index].isspace() and not _is_cjk(text[index]):
            index += 1
        result.append((text[start:index], start, index))
    return tuple(result)


_CJK_RANGES = (
    (0x3040, 0x30FF),  # kana
    (0x3400, 0x4DBF),  # CJK extension A
    (0x4E00, 0x9FFF),  # CJK unified
    (0xF900, 0xFAFF),  # compatibility ideographs
    (0xAC00, 0xD7AF),  # hangul
)
_CJK_PUNCTUATION = frozenset("、。，．！？「」『』（）【】〈〉《》・…‥〜")


def _is_cjk(char: str) -> bool:
    code = ord(char)
    return any(start <= code <= end for start, end in _CJK_RANGES)


def _is_cjk_punctuation(char: str) -> bool:
    return char in _CJK_PUNCTUATION


def timed_words(
    text: str,
    spans: Iterable[tuple[int, int]],
) -> tuple[WordTiming, ...]:
    """Attach token offsets to format-provided ``(start_ms, end_ms)`` spans.

    Formats that time whole words give one span per token; the last token owns
    any trailing span. A span count mismatch keeps offsets and drops times rather
    than guessing which word moved.
    """

    offsets = tokens(text)
    spans = tuple(spans)
    if len(spans) != len(offsets):
        return tuple(WordTiming(token, offset) for token, offset, _ in offsets)
    return tuple(
        WordTiming(token, offset, start, end)
        for (token, offset, _), (start, end) in zip(offsets, spans)
    )
