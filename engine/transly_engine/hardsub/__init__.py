"""Offline burned-in subtitle (hardsub) recognition and dual-track merge.

This package owns the picture-subtitle branch of the ``video_link`` pipeline:
region validation, PTS-based frame sampling with a 32x8 difference-hash skip,
two-consecutive-frame confirmation into cues, the pure dual-track merge, and the
optional single-cue polish. It reuses the T13 OCR capability for real inference
and the T19 media probe for the local-container identity; the real weights and a
real GPU are not available here, so the real-inference paths are complete but
classified as ``NOT VERIFIED`` and the deterministic fixture seam is what the
tests and the developer driver exercise.
"""

from __future__ import annotations

from .cues import HardsubCue, assemble_cues, normalize_text
from .dhash import difference_hash, hamming_distance
from .merge import (
    CoverageDiagnostic,
    MergeCue,
    MergeResult,
    detect_language,
    estimate_offset,
    merge_cues,
    normalized_similarity,
)
from .polish import polish_cue
from .region import (
    MIN_REGION_HEIGHT_PX,
    MIN_REGION_WIDTH_PX,
    Region,
    region_to_pixels,
    validate_region,
)
from .sampling import SampledFrame, dedupe_frames, sample_schedule
from .suggest import SuggestedRegion, suggest_regions

__all__ = [
    "CoverageDiagnostic",
    "HardsubCue",
    "MIN_REGION_HEIGHT_PX",
    "MIN_REGION_WIDTH_PX",
    "MergeCue",
    "MergeResult",
    "Region",
    "SampledFrame",
    "SuggestedRegion",
    "assemble_cues",
    "dedupe_frames",
    "detect_language",
    "difference_hash",
    "estimate_offset",
    "hamming_distance",
    "merge_cues",
    "normalize_text",
    "normalized_similarity",
    "polish_cue",
    "region_to_pixels",
    "sample_schedule",
    "suggest_regions",
    "validate_region",
]
