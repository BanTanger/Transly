"""Region metrics: fill IoU and layout overflow (Q07).

Polygons are pixel-space convex quads (the corpus uses quadrilaterals). IoU uses
the shoelace area and Sutherland-Hodgman clipping; one-to-one matching is a
greedy max-IoU assignment (the page holds a handful of blocks, so greedy matches
the Hungarian optimum on the eval scale and is deterministic). Overflow loads the
raster alpha masks with Pillow and counts glyph pixels outside ``allowed_ink``.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

__all__ = [
    "fill_iou",
    "overflow_metrics",
    "polygon_area",
    "polygon_iou",
    "region_metrics",
    "structure_metrics",
    "visual_metrics",
]


def polygon_area(points: list[tuple[float, float]]) -> float:
    if len(points) < 3:
        return 0.0
    total = 0.0
    n = len(points)
    for i in range(n):
        x1, y1 = points[i]
        x2, y2 = points[(i + 1) % n]
        total += x1 * y2 - x2 * y1
    return abs(total) / 2.0


def _clip(polygon: list[tuple[float, float]], edge: tuple[tuple[float, float], tuple[float, float]]) -> list[tuple[float, float]]:
    """Sutherland-Hodgman clip of a convex polygon against one half-plane."""

    (ax, ay), (bx, by) = edge
    inside = lambda p: (bx - ax) * (p[1] - ay) - (by - ay) * (p[0] - ax) >= 0
    intersect = lambda p, q: _line_intersect(edge, (p, q))
    out: list[tuple[float, float]] = []
    for i in range(len(polygon)):
        current = polygon[i]
        previous = polygon[i - 1]
        current_in = inside(current)
        previous_in = inside(previous)
        if current_in:
            if not previous_in:
                out.append(intersect(previous, current))
            out.append(current)
        elif previous_in:
            out.append(intersect(previous, current))
    return out


def _line_intersect(
    line1: tuple[tuple[float, float], tuple[float, float]],
    line2: tuple[tuple[float, float], tuple[float, float]],
) -> tuple[float, float]:
    (x1, y1), (x2, y2) = line1
    (x3, y3), (x4, y4) = line2
    denom = (x1 - x2) * (y3 - y4) - (y1 - y2) * (x3 - x4)
    if denom == 0:
        return (x3, y3)
    t = ((x1 - x3) * (y3 - y4) - (y1 - y3) * (x3 - x4)) / denom
    return (x1 + t * (x2 - x1), y1 + t * (y2 - y1))


def polygon_iou(
    a: list[tuple[float, float]],
    b: list[tuple[float, float]],
) -> float:
    """IoU of two convex polygons."""

    area_a = polygon_area(a)
    area_b = polygon_area(b)
    if area_a == 0 or area_b == 0:
        return 0.0
    clip = list(b)
    n = len(a)
    for i in range(n):
        clip = _clip(clip, (a[i], a[(i + 1) % n]))
        if not clip:
            return 0.0
    intersection = polygon_area(clip)
    union = area_a + area_b - intersection
    return intersection / union if union else 0.0


def _match_regions(
    predicted: list[dict[str, Any]],
    golden: list[dict[str, Any]],
) -> list[tuple[dict[str, Any], dict[str, Any] | None, float]]:
    """Greedy one-to-one max-IoU matching, highest IoU first."""

    pairs: list[tuple[int, int, float]] = []
    for i, p in enumerate(predicted):
        for j, g in enumerate(golden):
            iou = polygon_iou(
                _as_points(p.get("placement_polygon_px") or p.get("polygon")),
                _as_points(g.get("placement_polygon_px") or g.get("text_polygon_px")),
            )
            if iou > 0:
                pairs.append((i, j, iou))
    pairs.sort(key=lambda item: item[2], reverse=True)
    used_pred: set[int] = set()
    used_gold: set[int] = set()
    matched: list[tuple[dict[str, Any], dict[str, Any] | None, float]] = []
    for i, j, iou in pairs:
        if i in used_pred or j in used_gold:
            continue
        used_pred.add(i)
        used_gold.add(j)
        matched.append((predicted[i], golden[j], iou))
    for i, p in enumerate(predicted):
        if i not in used_pred:
            matched.append((p, None, 0.0))
    return matched


def _as_points(poly: Any) -> list[tuple[float, float]]:
    if not poly:
        return []
    if isinstance(poly, dict) and "points" in poly:
        poly = poly["points"]
    if poly and not isinstance(poly[0], (list, tuple)):
        # Flat coordinate list [x0, y0, x1, y0, ...] as used by the golden layout.
        flat = list(poly)
        return [(float(flat[i]), float(flat[i + 1])) for i in range(0, len(flat) - 1, 2)]
    return [(float(x), float(y)) for x, y in poly]


def fill_iou(
    predicted_regions: list[dict[str, Any]],
    golden_regions: list[dict[str, Any]],
) -> dict[str, Any]:
    """Region fill IoU: mean over matched pages, per-sample floor."""

    matched = _match_regions(predicted_regions, golden_regions)
    denominator = max(len(golden_regions), len(predicted_regions))
    total = sum(iou for _, _, iou in matched)
    value = total / denominator if denominator else 1.0
    return {
        "metric": "fill_iou",
        "value": value,
        "numerator": total,
        "denominator": denominator,
        "per_sample_pass": value >= 0.75,
    }


def overflow_metrics(
    predicted_regions: list[dict[str, Any]],
    golden_regions: list[dict[str, Any]],
    *,
    work_dir: Path,
) -> dict[str, Any]:
    """Pixel and block overflow rates from raster glyph/ink masks."""

    try:
        from PIL import Image  # imported lazily; Pillow is a test dependency
    except ImportError:
        return {
            "metric": "overflow",
            "value": None,
            "not_applicable": True,
            "not_applicable_reason": "Pillow unavailable for mask rasterization",
        }

    total_glyph = 0
    total_overflow = 0
    blocks_with_overflow = 0
    total_blocks = 0
    golden_by_block = {g.get("block_id"): g for g in golden_regions}
    for region in predicted_regions:
        total_blocks += 1
        glyph_path = region.get("glyph_mask")
        block_id = region.get("block_id") or region.get("source_block")
        allowed_path = (golden_by_block.get(block_id) or {}).get("allowed_ink_mask")
        if not glyph_path or not allowed_path:
            continue
        glyph = _load_mask(work_dir, glyph_path)
        allowed = _load_mask(work_dir, allowed_path)
        if glyph is None or allowed is None:
            continue
        glyph_pixels = int((glyph > 0).sum())
        overflow_pixels = int(((glyph > 0) & (allowed == 0)).sum())
        total_glyph += glyph_pixels
        total_overflow += overflow_pixels
        if overflow_pixels > 0:
            blocks_with_overflow += 1

    pixel_rate = total_overflow / total_glyph if total_glyph else 0.0
    block_rate = blocks_with_overflow / total_blocks if total_blocks else 0.0
    zero_flags = {
        "protected_intrusion": sum(
            1 for r in predicted_regions if r.get("protected_intrusion")
        ),
        "missing_glyph": sum(1 for r in predicted_regions if r.get("missing_glyph")),
        "truncated_glyph": sum(1 for r in predicted_regions if r.get("truncated_glyph")),
        "below_min_font": sum(1 for r in predicted_regions if r.get("below_min_font")),
    }
    return {
        "metric": "overflow",
        "pixel_rate": pixel_rate,
        "block_rate": block_rate,
        "value": pixel_rate,
        "per_sample_pass": pixel_rate <= 0.005 and block_rate <= 0.02,
        **zero_flags,
    }


def _load_mask(work_dir: Path, rel_path: str):
    import numpy as np
    from PIL import Image

    path = Path(rel_path)
    if not path.is_absolute():
        path = work_dir / path
    if not path.is_file():
        return None
    try:
        return np.asarray(Image.open(path).convert("L"))
    except OSError:
        return None


def region_metrics(
    predicted_regions: list[dict[str, Any]],
    golden_regions: list[dict[str, Any]],
    *,
    work_dir: Path,
) -> dict[str, Any]:
    iou = fill_iou(predicted_regions, golden_regions)
    overflow = overflow_metrics(predicted_regions, golden_regions, work_dir=work_dir)
    return {"fill_iou": iou, "overflow": overflow}


def structure_metrics(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Structure compliance (Q07): 1.0 unless a human record flags a structure
    defect (page count/size/order, table cell ownership, comic reading order).

    Structure is a human check, so an empty ``records`` list is ``missing_human``
    and never a model-substituted pass — exactly like the rubric.
    """

    defects = sum(
        1
        for record in records
        for defect in record.get("defects", [])
        if defect.get("kind") == "structure"
    )
    if not records:
        return {
            "metric": "structure",
            "value": None,
            "structure_compliance": None,
            "missing_human": True,
            "missing_reason": "structure review pending",
            "record_count": 0,
        }
    compliance = 1.0 if defects == 0 else 0.0
    return {
        "metric": "structure",
        "value": compliance,
        "structure_compliance": compliance,
        "defects": defects,
        "record_count": len(records),
    }


def visual_metrics(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Visual defects (Q07): count of human-flagged visual defects (erased line
    art, residual source text, mismatched bubbles, missing/unreadable glyphs).

    Visual defects are a human check, so an empty ``records`` list is
    ``missing_human`` and never a model-substituted pass.
    """

    defects = sum(
        1
        for record in records
        for defect in record.get("defects", [])
        if defect.get("kind") == "visual"
    )
    if not records:
        return {
            "metric": "visual",
            "value": None,
            "visual_defects": None,
            "missing_human": True,
            "missing_reason": "visual review pending",
            "record_count": 0,
        }
    return {
        "metric": "visual",
        "value": defects,
        "visual_defects": defects,
        "record_count": len(records),
    }
