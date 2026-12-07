"""Stage payload adapter: cues to `Segment` candidates.

One candidate is one sentence. Its ``origin_locator`` names the source cue and
its position inside that cue, so two identical lines never collapse and a
retranslation addresses the same source cue again::

    subtitle:v1:<format>:<track>:c<1-based cue>:<start>-<end>:s<sentence>

``source_start``/``source_end`` are Unicode scalar offsets into the request text
that the cue region was located in. Ranges are ordered and disjoint, which is
what the frozen `SegmentOutput` contract and the Rust handler both check.
"""

from __future__ import annotations

from .align import align_document
from .model import SubtitleDocument

__all__ = ["LOCATOR_PREFIX", "locator_for", "segment_candidates"]

LOCATOR_PREFIX = "subtitle"


def locator_for(document: SubtitleDocument, ordinal: int, start_ms: int, end_ms: int, index: int) -> str:
    return (
        f"{LOCATOR_PREFIX}:v1:{document.format}:{document.track_key}"
        f":c{ordinal + 1}:{start_ms}-{end_ms}:s{index}"
    )


def segment_candidates(document: SubtitleDocument) -> list[dict[str, object]]:
    """One candidate per aligned sentence, in document order."""

    report = align_document(document)
    candidates: list[dict[str, object]] = []
    for sentence in report.sentences:
        cue = sentence.cue
        candidates.append(
            {
                "source_text": sentence.text,
                "origin_locator": locator_for(
                    document, cue.ordinal, cue.start_ms, cue.end_ms, sentence.index
                ),
                "source_start": sentence.raw_start,
                "source_end": sentence.raw_end,
            }
        )
    return candidates
