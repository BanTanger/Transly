"""Text-level automatic metrics: chrF, CER/WER, normalization and grapheme count.

All of these run offline and never import a translation model. chrF is a faithful
reimplementation of sacreBLEU's character chrF (``char_order=6``, ``word_order=0``,
``beta=2``, ``lowercase=false``), including the space padding and whitespace
collapse sacreBLEU applies; the score is returned on the 0-100 scale.
"""

from __future__ import annotations

import re
import unicodedata
from collections import Counter

__all__ = [
    "GraphemeCounter",
    "cer",
    "chrf",
    "count_chars",
    "grapheme_count",
    "normalize_ocr",
    "segment_chrf",
    "wer",
]

_SPACE_RE = re.compile(r"\s+")


def _is_punctuation(ch: str) -> bool:
    return unicodedata.category(ch).startswith("P")


class GraphemeCounter:
    """Approximate Unicode grapheme-cluster counter.

    A grapheme is a base code point plus any following combining marks
    (``Mn``/``Mc``/``Me``), zero-width joiners and variation selectors. This is
    adequate for the CJK and Latin text in the corpus; it is not a full UAX #29
    segmentation.
    """

    @staticmethod
    def count(text: str) -> int:
        total = 0
        i = 0
        n = len(text)
        while i < n:
            if unicodedata.category(text[i]).startswith("M"):
                # A stray combining mark attaches to nothing; still consume it.
                i += 1
                continue
            i += 1
            while i < n:
                ch = text[i]
                if unicodedata.category(ch).startswith("M") or ch in ("\u200d", "\ufe0e", "\ufe0f", "\u20e3"):
                    i += 1
                else:
                    break
            total += 1
        return total


def grapheme_count(text: str) -> int:
    return GraphemeCounter.count(text)


def count_chars(text: str, lang: str) -> int:
    """Rendered char count per #17 §指标计算与硬门限.

    CJK (zh/ja) excludes all whitespace and newlines; English excludes newlines
    but keeps inter-word spaces. Both include punctuation.
    """

    if lang in ("zh", "zh-Hans", "zh-Hant", "ja"):
        return grapheme_count(re.sub(_SPACE_RE, "", text))
    return grapheme_count(text.replace("\n", ""))


def normalize_ocr(text: str) -> str:
    """OCR/ASR normalization: NFC, drop Unicode punctuation and whitespace.

    Symbols, digits and case are preserved (the design forbids ITN rewrites,
    homophone substitution or deleting unrecognised characters). English
    casefold is applied only by :func:`wer`.
    """

    normalized = unicodedata.normalize("NFC", text)
    return "".join(
        ch for ch in normalized if not (ch.isspace() or _is_punctuation(ch))
    )


def _normalize_en_words(text: str) -> list[str]:
    casefolded = text.casefold()
    no_punct = "".join(" " if _is_punctuation(ch) else ch for ch in casefolded)
    return _SPACE_RE.sub(" ", no_punct).strip().split()


def _edit_ops(hypothesis: str, reference: str) -> tuple[int, int, int]:
    """Levenshtein distance decomposed into (substitutions, deletions, insertions)."""

    rows = len(reference)
    cols = len(hypothesis)
    # distance matrix
    distance = [[0] * (cols + 1) for _ in range(rows + 1)]
    for i in range(rows + 1):
        distance[i][0] = i
    for j in range(cols + 1):
        distance[0][j] = j
    for i in range(1, rows + 1):
        for j in range(1, cols + 1):
            if reference[i - 1] == hypothesis[j - 1]:
                distance[i][j] = distance[i - 1][j - 1]
            else:
                distance[i][j] = 1 + min(
                    distance[i - 1][j], distance[i][j - 1], distance[i - 1][j - 1]
                )
    # Backtrack to split the total into S/D/I.
    i, j = rows, cols
    substitutions = deletions = insertions = 0
    while i > 0 and j > 0:
        if reference[i - 1] == hypothesis[j - 1]:
            i -= 1
            j -= 1
        elif distance[i][j] == distance[i - 1][j - 1] + 1:
            substitutions += 1
            i -= 1
            j -= 1
        elif distance[i][j] == distance[i - 1][j] + 1:
            deletions += 1
            i -= 1
        else:
            insertions += 1
            j -= 1
    deletions += i
    insertions += j
    return substitutions, deletions, insertions


def cer(hypothesis: str, reference: str) -> float:
    """Character error rate = (S + D + I) / N, may exceed 1.

    ``hypothesis`` is the system output, ``reference`` the gold. A reference of
    length 0 returns 0.0 (silence is judged for hallucination separately).
    """

    hyp = normalize_ocr(hypothesis)
    ref = normalize_ocr(reference)
    if not ref:
        return 0.0
    substitutions, deletions, insertions = _edit_ops(hyp, ref)
    return (substitutions + deletions + insertions) / len(ref)


def wer(hypothesis: str, reference: str) -> float:
    """Word error rate for English: casefold, punctuation→space, split on spaces."""

    hyp = _normalize_en_words(hypothesis)
    ref = _normalize_en_words(reference)
    if not ref:
        return 0.0
    substitutions, deletions, insertions = _edit_ops(hyp, ref)
    return (substitutions + deletions + insertions) / len(ref)


def _char_ngrams(text: str, order: int) -> Counter:
    collapsed = _SPACE_RE.sub(" ", text)
    padded = " " * (order - 1) + collapsed + " " * (order - 1)
    return Counter(padded[i : i + order] for i in range(len(padded) - order + 1))


def segment_chrf(
    actual_segments: list[dict],
    golden_segments: list[dict],
    char_order: int = 6,
    beta: float = 2.0,
) -> dict:
    """Sample chrF: per segment, best score over all reference translations,
    weighted by source character count, then averaged over segments.

    Actual segments are aligned to golden segments by normalized source text
    (exact match), falling back to positional order when the extraction changed
    the segmentation.
    """

    golden_by_source: dict[str, dict] = {}
    for segment in golden_segments:
        key = normalize_ocr(segment.get("source_text", ""))
        golden_by_source.setdefault(key, segment)

    weighted = 0.0
    weight_total = 0
    scores: list[float] = []
    for index, segment in enumerate(actual_segments):
        translations = segment.get("translations") or []
        hypothesis = translations[-1] if translations else segment.get("text")
        if not hypothesis:
            continue
        key = normalize_ocr(segment.get("source_text", ""))
        golden = golden_by_source.get(key)
        if golden is None and index < len(golden_segments):
            golden = golden_segments[index]
        references = (golden or {}).get("translations") or []
        if not references:
            continue
        best = max(chrf(hypothesis, ref, char_order=char_order, beta=beta) for ref in references)
        weight = len(segment.get("source_text") or "")
        if weight == 0:
            weight = 1
        weighted += best * weight
        weight_total += weight
        scores.append(best)
    value = weighted / weight_total if weight_total else None
    return {
        "metric": "chrf",
        "value": value,
        "per_segment_scores": scores,
        "segment_count": len(scores),
    }


def chrf(hypothesis: str, reference: str, char_order: int = 6, beta: float = 2.0) -> float:
    """Character chrF on the 0-100 scale, matching sacreBLEU's chrF definition.

    ``word_order=0`` and ``lowercase=false`` are fixed by the frozen policy.
    """

    if char_order < 1:
        raise ValueError("char_order must be >= 1")
    hyp_ngrams: list[Counter] = []
    ref_ngrams: list[Counter] = []
    for order in range(1, char_order + 1):
        hyp_ngrams.append(_char_ngrams(hypothesis, order))
        ref_ngrams.append(_char_ngrams(reference, order))

    scores: list[float] = []
    for order in range(char_order):
        hyp = hyp_ngrams[order]
        ref = ref_ngrams[order]
        total_hyp = sum(hyp.values())
        total_ref = sum(ref.values())
        if total_hyp == 0 or total_ref == 0:
            scores.append(0.0)
            continue
        matched = sum((hyp & ref).values())
        precision = matched / total_hyp
        recall = matched / total_ref
        denominator = beta * beta * precision + recall
        if denominator == 0:
            scores.append(0.0)
        else:
            scores.append((1 + beta * beta) * precision * recall / denominator)
    return 100.0 * sum(scores) / len(scores)
