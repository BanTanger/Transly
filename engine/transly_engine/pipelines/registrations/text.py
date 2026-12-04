"""Delivered text routes for the `capture` pipeline.

Only the deterministic `segment` stage lives in Python. `translate` runs in Rust
through the selected real provider, so it is deliberately not registered here:
advertising an unimplemented handler would turn a missing capability into a fake
success.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from transly_engine.generated import ContractViolation, validate
from transly_engine.pipelines.registry import Route
from transly_engine.translate.segmentation import split_sentences

__all__ = ["ROUTES", "segment"]


def segment(context: Any) -> Mapping[str, Any]:
    """Split the frozen `SegmentUnit` payload into `SegmentOutput` candidates."""

    payload = context.payload
    if not isinstance(payload, Mapping):
        raise ValueError("segment payload must be an object")
    source_text = payload.get("source_text")
    source_lang = payload.get("source_lang")
    if not isinstance(source_text, str) or not source_text:
        raise ValueError("segment payload requires source_text")
    if not isinstance(source_lang, str) or not source_lang:
        raise ValueError("segment payload requires source_lang")
    output = {
        "segments": [sentence.as_candidate() for sentence in split_sentences(source_text)],
    }
    try:
        validate("SegmentOutput", output)
    except ContractViolation as error:
        raise ValueError("segmentation produced an invalid SegmentOutput") from error
    return output


ROUTES = (
    Route(
        pipeline="capture",
        stage="segment",
        input_subtype="text",
        output_format="none",
        handler=segment,
    ),
)
