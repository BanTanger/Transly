"""End-to-end OCR pipeline: detection, recognition, geometry, order, warnings."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from transly_engine.ocr import (
    LOW_CONFIDENCE_THRESHOLD,
    DuplicateLocatorError,
    MissingModelError,
    OcrPageResult,
    resolve_model_assets,
    run_ocr,
)

FIXTURE_ROOT = Path(__file__).resolve().parents[3] / "tests" / "fixtures" / "visual"
MANGA_PAGE = FIXTURE_ROOT / "manga-page-01.png"
DETECTOR = FIXTURE_ROOT / "manga-page-01.detector.json"


def _write_detector(
    tmp_path: Path,
    regions: list[dict],
    *,
    width: int = 1125,
    height: int = 1635,
) -> Path:
    fixture = tmp_path / "page.detector.json"
    fixture.write_text(
        json.dumps(
            {
                "page": {"width": width, "height": height},
                "reading_direction": "rtl",
                "source_lang": "ja",
                "regions": regions,
            }
        ),
        encoding="utf-8",
    )
    return fixture


def _region(x0: int, y0: int, x1: int, y1: int, text: str, confidence: float = 0.95) -> dict:
    return {
        "polygon": [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
        "confidence": confidence,
        "panel": 0,
        "bubble": 0,
        "line": 0,
        "text": text,
    }


def test_real_fixture_produces_rtl_reproducible_order():
    first = run_ocr(MANGA_PAGE, model_assets=resolve_model_assets(Path(".")), fixture_path=DETECTOR)
    second = run_ocr(MANGA_PAGE, model_assets=resolve_model_assets(Path(".")), fixture_path=DETECTOR)
    assert [b.locator for b in first.blocks] == [b.locator for b in second.blocks]
    assert [b.source_text for b in first.blocks] == [
        "こんにちは",
        "世界",
        "漫画",
        "よろしく",
        "終わり",
    ]
    assert first.reading_direction == "rtl"
    assert all(b.writing_mode == "vertical_rl" for b in first.blocks)


def test_normalized_bbox_is_within_unit_range():
    result = run_ocr(MANGA_PAGE, model_assets=resolve_model_assets(Path(".")), fixture_path=DETECTOR)
    for block in result.blocks:
        x0, y0, x1, y1 = block.bbox
        assert 0.0 <= x0 < x1 <= 1.0
        assert 0.0 <= y0 < y1 <= 1.0


def test_low_confidence_attaches_warning_and_keeps_text(tmp_path):
    fixture = _write_detector(
        tmp_path,
        [_region(100, 100, 200, 300, "低信頼", confidence=LOW_CONFIDENCE_THRESHOLD - 0.1)],
    )
    result = run_ocr(MANGA_PAGE, model_assets=resolve_model_assets(Path(".")), fixture_path=fixture)
    assert any(w.code == "OCR_LOW_CONFIDENCE" for w in result.warnings)
    assert result.blocks  # the original text is kept, not dropped


def test_empty_recognition_warns_and_keeps_original_not_success(tmp_path):
    fixture = _write_detector(
        tmp_path,
        [_region(100, 100, 200, 300, "", confidence=1.0)],
    )
    result = run_ocr(MANGA_PAGE, model_assets=resolve_model_assets(Path(".")), fixture_path=fixture)
    assert any(w.code == "OCR_LOW_CONFIDENCE" for w in result.warnings)
    assert result.blocks == ()  # no fabricated translation


def test_missing_manga_model_pauses_without_fixture():
    with pytest.raises(MissingModelError):
        run_ocr(
            MANGA_PAGE,
            model_assets=resolve_model_assets(Path("/nonexistent-models")),
            fixture_path=None,
        )


def test_duplicate_locator_is_rejected(tmp_path):
    # Two regions sharing the same (panel, bubble, line) address resolve to the
    # same durable locator and must be refused, never silently re-attached.
    fixture = _write_detector(
        tmp_path,
        [
            _region(100, 100, 200, 300, "一"),
            _region(320, 100, 420, 300, "二"),
        ],
    )
    with pytest.raises(DuplicateLocatorError):
        run_ocr(
            MANGA_PAGE,
            model_assets=resolve_model_assets(Path(".")),
            fixture_path=fixture,
        )


def test_needs_review_reflects_geometry_ambiguity(tmp_path):
    # Two overlapping regions make the order ambiguous; the sorter flags review.
    fixture = _write_detector(
        tmp_path,
        [
            {"polygon": [[100, 100], [600, 100], [600, 600], [100, 600]], "confidence": 0.95, "panel": 0, "bubble": 0, "line": 0, "text": "一"},
            {"polygon": [[500, 500], [900, 500], [900, 900], [500, 900]], "confidence": 0.95, "panel": 0, "bubble": 1, "line": 0, "text": "二"},
        ],
    )
    result = run_ocr(
        MANGA_PAGE,
        model_assets=resolve_model_assets(Path(".")),
        fixture_path=fixture,
    )
    assert result.needs_review is True
