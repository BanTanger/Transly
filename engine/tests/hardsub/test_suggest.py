"""Request-only auto-suggest clustering of candidate subtitle regions."""

from __future__ import annotations

from transly_engine.hardsub import SampledFrame, suggest_regions


def _frame(pts: int, box: tuple[float, float, float, float] | None) -> SampledFrame:
    return SampledFrame(pts_ms=pts, dhash=pts, text="text" if box else "", box=box)


def test_single_band_is_one_full_coverage_candidate():
    band = (0.05, 0.85, 0.95, 0.95)
    frames = [_frame(pts, band) for pts in (500, 1000, 1500, 2000)]
    candidates = suggest_regions(frames)
    assert len(candidates) == 1
    assert candidates[0].coverage == 1.0
    assert (candidates[0].x0, candidates[0].y0, candidates[0].x1, candidates[0].y1) == band


def test_two_distinct_bands_sort_by_coverage():
    top = (0.1, 0.6, 0.4, 0.65)
    bottom = (0.05, 0.85, 0.95, 0.95)
    frames = [
        _frame(500, bottom),
        _frame(1000, bottom),
        _frame(1500, bottom),
        _frame(2000, top),
        _frame(2500, top),
    ]
    candidates = suggest_regions(frames)
    assert [candidate.coverage for candidate in candidates] == [0.6, 0.4]


def test_cluster_below_min_coverage_is_dropped():
    bottom = (0.05, 0.85, 0.95, 0.95)
    frames = [
        _frame(500, bottom),
        _frame(1000, bottom),
        _frame(1500, bottom),
        _frame(2000, bottom),
        _frame(2500, (0.5, 0.6, 0.55, 0.65)),  # one-off, 20% coverage
    ]
    candidates = suggest_regions(frames)
    assert len(candidates) == 1
    assert candidates[0].coverage == 0.8


def test_no_boxes_yields_no_candidates():
    assert suggest_regions([_frame(500, None), _frame(1000, None)]) == []


def test_boxes_outside_the_bottom_band_are_ignored():
    frames = [
        _frame(500, (0.1, 0.2, 0.4, 0.3)),  # top half, outside the 45% band
        _frame(1000, (0.1, 0.2, 0.4, 0.3)),
    ]
    assert suggest_regions(frames) == []


def test_candidate_region_is_usable_as_a_confirmed_region():
    from transly_engine.hardsub import validate_region

    candidate = suggest_regions([_frame(500, (0.05, 0.85, 0.95, 0.95))])[0]
    # A candidate is a normalized rectangle that passes structural validation.
    assert validate_region(candidate.region) == []
