"""Pure dual-track merge of picture (OCR) and speech (ASR) cues.

The merge never calls a model and never invents a timecode. It first detects
the two tracks' languages, estimates the time offset with a one-second bucket
cross-correlation, computes coverage diagnostics, then merges overlapping cues
by normalized similarity: >=0.6 becomes one cue with OCR text and ASR time
(``source="both"``, flagged ``needs_review`` below 0.9); <0.6 keeps both lines
inside one ``source="both"`` cue (docs/design/22-hardsub-ocr.md §5).
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass, field, replace

from .cues import normalize_text

__all__ = [
    "BUCKET_MS",
    "MAX_OFFSET_MS",
    "CoverageDiagnostic",
    "MergeCue",
    "MergeResult",
    "REVIEW_LOW",
    "REVIEW_MERGE",
    "detect_language",
    "estimate_offset",
    "merge_cues",
    "normalized_similarity",
]

BUCKET_MS = 1000
MAX_OFFSET_MS = 10_000
# A normalized similarity >= this merges two overlapping cues as one sentence.
REVIEW_MERGE = 0.6
# Below this the merged cue is flagged needs_review.
REVIEW_LOW = 0.9


@dataclass(frozen=True, slots=True)
class MergeCue:
    """One cue in either track, ready for the merge rules."""

    start_ms: int
    end_ms: int
    text: str
    source: str = "hardsub"
    confidence: float = 1.0
    needs_review: bool = False
    lines: tuple[str, ...] = field(default_factory=tuple)

    @classmethod
    def from_mapping(cls, entry: dict[str, object]) -> "MergeCue":
        lines = entry.get("lines")
        return cls(
            start_ms=int(entry["start_ms"]),
            end_ms=int(entry["end_ms"]),
            text=str(entry["text"]),
            source=str(entry.get("source", "hardsub")),
            needs_review=bool(entry.get("needs_review", False)),
            confidence=float(entry.get("confidence", 1.0)),
            lines=tuple(lines) if isinstance(lines, list) else (),
        )

    def to_dict(self) -> dict[str, object]:
        payload: dict[str, object] = {
            "text": self.text,
            "start_ms": self.start_ms,
            "end_ms": self.end_ms,
            "source": self.source,
        }
        if self.lines:
            payload["lines"] = list(self.lines)
        if self.needs_review:
            payload["needs_review"] = True
        return payload


@dataclass(frozen=True, slots=True)
class CoverageDiagnostic:
    """``covered_ratio`` = speech covered by subtitle; ``extra_ratio`` = subtitle
    without speech. Both are duration-based, not cue-count based."""

    covered_ratio: float
    extra_ratio: float


@dataclass(frozen=True, slots=True)
class MergeResult:
    cues: tuple[MergeCue, ...]
    relation: str
    offset_ms: int
    coverage: CoverageDiagnostic | None
    warnings: tuple[str, ...] = ()


def detect_language(text: str) -> str:
    """Coarse language tag: ``zh`` for CJK-heavy text, ``latin`` otherwise."""

    if not text:
        return "und"
    letters = [char for char in text if char.isalpha()]
    if not letters:
        return "und"
    cjk = sum(1 for char in letters if _is_cjk(char))
    return "zh" if cjk / len(letters) >= 0.5 else "latin"


def _is_cjk(char: str) -> bool:
    code = ord(char)
    return any(start <= code <= end for start, end in _CJK_RANGES)


_CJK_RANGES = (
    (0x3040, 0x30FF),
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xF900, 0xFAFF),
    (0xAC00, 0xD7AF),
)


def normalized_similarity(left: str, right: str) -> float:
    """Take the higher of bigram Jaccard and edit similarity after case folding."""

    a = normalize_text(left).casefold()
    b = normalize_text(right).casefold()
    if a == b:
        return 1.0
    if not a or not b:
        return 0.0
    jaccard = _bigram_jaccard(a, b)
    edit = 1.0 - _levenshtein(a, b) / max(len(a), len(b))
    return max(jaccard, edit)


def _bigrams(text: str) -> set[str]:
    if len(text) == 1:
        return {text}
    return {text[i : i + 2] for i in range(len(text) - 1)}


def _bigram_jaccard(a: str, b: str) -> float:
    left = _bigrams(a)
    right = _bigrams(b)
    union = left | right
    if not union:
        return 0.0
    return len(left & right) / len(union)


def _levenshtein(a: str, b: str) -> int:
    if not a:
        return len(b)
    if not b:
        return len(a)
    previous = list(range(len(b) + 1))
    for i, left_char in enumerate(a, 1):
        current = [i]
        for j, right_char in enumerate(b, 1):
            current.append(
                min(
                    current[-1] + 1,
                    previous[j] + 1,
                    previous[j - 1] + (left_char != right_char),
                )
            )
        previous = current
    return previous[-1]


def estimate_offset(
    ocr_cues: Iterable[MergeCue],
    asr_cues: Iterable[MergeCue],
    *,
    max_offset_ms: int = MAX_OFFSET_MS,
    bucket_ms: int = BUCKET_MS,
) -> int:
    """Estimate the ASR-relative-to-OCR offset by bucket cross-correlation.

    A positive result means ASR is later than OCR; aligning ASR to the picture
    therefore shifts ASR cues by ``-offset``. A peak alone can align unrelated
    sparse tracks. Require a confident sentence match that overlaps at that shift.
    """

    picture = _bucket_cues(ocr_cues, bucket_ms)
    speech = _bucket_cues(asr_cues, bucket_ms)
    if not picture or not speech:
        return 0
    best_shift = 0
    best_score = -1
    max_buckets = max_offset_ms // bucket_ms
    for shift in range(-max_buckets, max_buckets + 1):
        score = sum(bucket + shift in speech for bucket in picture)
        if score > best_score or (score == best_score and abs(shift) < abs(best_shift)):
            best_score = score
            best_shift = shift
    if not best_shift:
        return 0

    offset = best_shift * bucket_ms
    for bucket, captions in picture.items():
        for spoken in speech.get(bucket + best_shift, ()):
            for caption in captions:
                if (
                    caption.start_ms + offset < spoken.end_ms
                    and spoken.start_ms < caption.end_ms + offset
                    and normalize_text(caption.text)
                    and normalized_similarity(caption.text, spoken.text) >= REVIEW_LOW
                ):
                    return offset
    return 0


def _bucket_cues(cues: Iterable[MergeCue], bucket_ms: int) -> dict[int, list[MergeCue]]:
    buckets: dict[int, list[MergeCue]] = {}
    for cue in cues:
        start = cue.start_ms // bucket_ms
        end = (cue.end_ms - 1) // bucket_ms
        for bucket in range(start, end + 1):
            buckets.setdefault(bucket, []).append(cue)
    return buckets


def merge_cues(ocr_cues: Iterable[MergeCue], asr_cues: Iterable[MergeCue]) -> MergeResult:
    """Merge the picture and speech tracks into a single ordered cue list."""

    picture = list(ocr_cues)
    speech = list(asr_cues)
    if not picture and not speech:
        return MergeResult((), "empty", 0, None)
    if not speech:
        return MergeResult(tuple(picture), "ocr_only", 0, None)
    if not picture:
        return MergeResult(tuple(_as_asr(cue) for cue in speech), "asr_only", 0, None)

    picture_text = " ".join(cue.text for cue in picture)
    speech_text = " ".join(cue.text for cue in speech)
    picture_lang = detect_language(picture_text)
    speech_lang = detect_language(speech_text)
    if (
        picture_lang != "und"
        and speech_lang != "und"
        and picture_lang != speech_lang
    ):
        return MergeResult(
            tuple(picture),
            "different_language",
            0,
            None,
            (
                "picture and speech text are in different languages; "
                "keeping the picture text",
            ),
        )

    offset = estimate_offset(picture, speech)
    coverage = _coverage(picture, speech, offset)
    warnings: list[str] = []
    if abs(offset) > 1000:
        warnings.append(
            f"audio and picture are out of sync by {offset}ms; timing follows the picture"
        )
    relation = _classify(coverage)
    merged = _rule_merge(picture, speech, offset)
    return MergeResult(tuple(merged), relation, offset, coverage, tuple(warnings))


def _as_asr(cue: MergeCue) -> MergeCue:
    return replace(cue, source="asr")


def _classify(coverage: CoverageDiagnostic) -> str:
    if coverage.covered_ratio >= 0.8:
        return "same"
    return "complementary"


def _coverage(
    picture: list[MergeCue], speech: list[MergeCue], offset: int
) -> CoverageDiagnostic:
    aligned = [replace(cue, start_ms=cue.start_ms - offset, end_ms=cue.end_ms - offset) for cue in speech]
    picture_intervals = _merged_intervals(picture)
    speech_intervals = _merged_intervals(aligned)
    speech_total = _duration(speech_intervals)
    picture_total = _duration(picture_intervals)
    overlap = 0
    for pic_start, pic_end in picture_intervals:
        for spk_start, spk_end in speech_intervals:
            overlap += max(0, min(pic_end, spk_end) - max(pic_start, spk_start))
    covered = overlap / speech_total if speech_total else 0.0
    extra = (picture_total - overlap) / picture_total if picture_total else 0.0
    return CoverageDiagnostic(round(covered, 3), round(extra, 3))


def _merged_intervals(cues: list[MergeCue]) -> list[tuple[int, int]]:
    if not cues:
        return []
    intervals = sorted((cue.start_ms, cue.end_ms) for cue in cues)
    merged: list[list[int]] = [list(intervals[0])]
    for start, end in intervals[1:]:
        if start <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    return [(start, end) for start, end in merged]


def _duration(intervals: list[tuple[int, int]]) -> int:
    return sum(end - start for start, end in intervals)


def _rule_merge(
    picture: list[MergeCue], speech: list[MergeCue], offset: int
) -> list[MergeCue]:
    aligned = [
        replace(cue, start_ms=max(0, cue.start_ms - offset), end_ms=cue.end_ms - offset)
        for cue in speech if cue.end_ms > offset
    ]
    consumed: set[int] = set()
    result: list[MergeCue] = []
    for pic in picture:
        best_index = -1
        best_overlap = 0
        for index, cue in enumerate(aligned):
            if index in consumed:
                continue
            overlap = max(0, min(pic.end_ms, cue.end_ms) - max(pic.start_ms, cue.start_ms))
            if overlap > best_overlap:
                best_overlap = overlap
                best_index = index
        if best_index < 0 or best_overlap == 0:
            result.append(pic)
            continue
        asr_cue = aligned[best_index]
        consumed.add(best_index)
        result.append(_merge_pair(pic, asr_cue))
    for index, cue in enumerate(aligned):
        if index not in consumed:
            result.append(replace(cue, source="asr"))
    result.sort(key=lambda cue: cue.start_ms)
    return result


def _merge_pair(picture: MergeCue, speech: MergeCue) -> MergeCue:
    similarity = normalized_similarity(picture.text, speech.text)
    confidence = min(picture.confidence, speech.confidence)
    if similarity >= REVIEW_MERGE:
        return MergeCue(
            start_ms=speech.start_ms,
            end_ms=speech.end_ms,
            text=picture.text,
            source="both",
            confidence=confidence,
            needs_review=similarity < REVIEW_LOW,
            lines=(picture.text,),
        )
    lines = (picture.text, speech.text)
    return MergeCue(
        start_ms=min(picture.start_ms, speech.start_ms),
        end_ms=max(picture.end_ms, speech.end_ms),
        text="\n".join(lines),
        source="both",
        confidence=confidence,
        needs_review=False,
        lines=lines,
    )
