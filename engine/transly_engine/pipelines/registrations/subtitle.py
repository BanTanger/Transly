"""Delivered subtitle route: `segment` for the `subtitle` pipeline.

The frozen unit contract can carry one text payload per unit and one
`SegmentOutput` back, so the subtitle capability runs as the `segment` stage: the
request text is the subtitle document itself, and the handler parses it,
aligns sentences to cues and returns candidates whose locators name the cue. No
other stage of the pipeline is advertised here; a route without a payload shape
would be a fake success.

The route key uses the `cue` input subtype, which the engine derives from a Job
that requests a subtitle output format (srt, ass or vtt). That keeps the text
`capture` route unambiguous without touching the payload union.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from transly_engine.generated import ContractViolation, validate
from transly_engine.pipelines.registry import Route
from transly_engine.subtitle import parse_document, segment_candidates

__all__ = ["ROUTES", "segment"]


def segment(context: Any) -> Mapping[str, Any]:
    """Parse one subtitle document and return its `SegmentOutput`."""

    payload = context.payload
    if not isinstance(payload, Mapping):
        raise ValueError("segment payload must be an object")
    source_text = payload.get("source_text")
    source_lang = payload.get("source_lang")
    if not isinstance(source_text, str) or not source_text:
        raise ValueError("segment payload requires source_text")
    if not isinstance(source_lang, str) or not source_lang:
        raise ValueError("segment payload requires source_lang")
    document = parse_document(source_text, source_language=source_lang)
    output = {"segments": segment_candidates(document)}
    try:
        validate("SegmentOutput", output)
    except ContractViolation as error:
        raise ValueError("subtitle segmentation produced an invalid SegmentOutput") from error
    return output


ROUTES = (
    Route(
        pipeline="subtitle",
        stage="segment",
        input_subtype="cue",
        output_format="none",
        handler=segment,
    ),
)
