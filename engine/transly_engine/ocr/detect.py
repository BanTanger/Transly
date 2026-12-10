"""Text detection for OCR.

The real detector is comic-text-detector served through onnxruntime; the model
is admitted by the runtime and its path comes from the verified asset set, never
downloaded here. When the ONNX weight is absent the adapter raises
``MissingModelError`` so the caller pauses instead of substituting a fake region.
A missing Python inference runtime raises ``DependencyError`` (a packaging
defect), never ``MissingModelError``.

The synthetic detector is a deterministic test seam: it reads the same region
shape the ONNX detector produces, from a JSON fixture, so geometry and reading
order are exercised without weights. The seam is enabled only by the explicit
``--test-fixtures`` engine argument, never by an environment variable.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, Protocol

from .errors import (
    DependencyError,
    InvalidGeometryError,
    MissingModelError,
    OcrError,
    UnsupportedImageError,
)
from .geometry import GeometryError, normalize_polygon
from .model_assets import ModelAssets
from .types import DetectedRegion, Polygon

__all__ = [
    "Detector",
    "DetectorOutput",
    "OnnxComicDetector",
    "SyntheticDetector",
    "build_detector",
    "load_detector_fixture",
]

# comic-text-detector resizes the shorter side to this many pixels; the model is
# trained at 1024 so the adapter feeds the same scale.
COMIC_INPUT_SIZE = 1024


class DetectorOutput:
    """Detection result: regions plus the page geometry they are normalized to."""

    __slots__ = ("regions", "width", "height", "reading_direction", "source_lang")

    def __init__(
        self,
        regions: list[DetectedRegion],
        *,
        width: int,
        height: int,
        reading_direction: str,
        source_lang: str | None,
    ) -> None:
        self.regions = regions
        self.width = width
        self.height = height
        self.reading_direction = reading_direction
        self.source_lang = source_lang


class Detector(Protocol):
    """One detector implementation."""

    def detect(self, image_path: Path) -> DetectorOutput:
        """Return normalized regions for one page."""


def decode_page(image_path: Path) -> tuple[int, int, Any]:
    """Decode a page to RGB with Pillow; the one page read the adapter makes.

    The detector decodes through Pillow, so the adapter accepts exactly what
    Pillow decodes: PNG, JPEG, WebP, GIF, BMP, TIFF and AVIF, instead of a
    header probe that only understood PNG (#120). A page Pillow cannot decode is
    a classified ``UnsupportedImageError``. The exception type depends on the
    codec (``OSError``, ``RuntimeError`` for an AVIF frame Pillow refuses, and
    ``ValueError`` in some plugins), so the read is classified as a unit, as
    ``image.pipeline.load_page`` does for the typeset stages.
    """

    if not image_path.is_file():
        raise UnsupportedImageError(f"image is not a file: {image_path}")
    pillow = _import("PIL.Image")
    try:
        with pillow.open(image_path) as handle:
            width, height = handle.size
            rgb = handle.convert("RGB")
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedImageError(f"page cannot be decoded: {image_path}") from error
    if width <= 0 or height <= 0:
        raise UnsupportedImageError("page has invalid dimensions")
    return width, height, rgb


def load_detector_fixture(path: Path) -> dict[str, Any]:
    """Read a synthetic detector fixture (JSON)."""

    with path.open("r", encoding="utf-8") as handle:
        data = json.load(handle)
    if not isinstance(data, dict):
        raise OcrError("detector fixture must be a JSON object")
    return data


class OnnxComicDetector:
    """comic-text-detector through onnxruntime.

    The ONNX session is built lazily from the verified asset so importing this
    module never touches a weight. Inference runs the real model; the exact
    input/output tensor contract is written against ``mayocream/comic-text-detector-onnx``
    and is unverifiable here because the catalog weight is not redistributed.
    """

    def __init__(self, assets: ModelAssets) -> None:
        self._assets = assets

    def detect(self, image_path: Path) -> DetectorOutput:
        width, height, rgb = decode_page(image_path)
        self._assets.require_detector()
        np = _import("numpy")
        ort = _import("onnxruntime")

        model_path = (
            self._assets.files_dir(self._assets.detector)
            / "comic-text-detector.onnx"
        )
        session = ort.InferenceSession(
            str(model_path), providers=["CPUExecutionProvider"]
        )
        tensor = _comic_preprocess(np, rgb)
        input_name = session.get_inputs()[0].name
        output = session.run(None, {input_name: tensor})
        regions = _comic_postprocess(np, output)
        return DetectorOutput(
            regions=regions,
            width=width,
            height=height,
            reading_direction="rtl",
            source_lang=None,
        )


def _import(module: str):
    """Lazy import with a classified ``DependencyError`` instead of ImportError."""

    try:
        return __import__(module, fromlist=["*"])
    except ImportError as error:
        raise DependencyError(module) from error


def _comic_preprocess(np: Any, rgb: Any) -> Any:
    """Decode, resize to the model scale and normalize to NCHW float32."""

    array = np.asarray(rgb, dtype=np.float32) / 255.0
    height, width = array.shape[:2]
    scale = COMIC_INPUT_SIZE / float(min(height, width))
    target_h = max(COMIC_INPUT_SIZE, int(round(height * scale)))
    target_w = max(COMIC_INPUT_SIZE, int(round(width * scale)))
    resized = np.asarray(rgb.resize((target_w, target_h)), dtype=np.float32) / 255.0
    tensor = resized.transpose(2, 0, 1)[None, :, :, :]
    return tensor


def _comic_postprocess(np: Any, output: list[Any]) -> list[DetectedRegion]:
    """Turn the detector's segmentation output into normalized regions.

    The model emits a text-region mask (and, in the full checkpoint, a
    panel/bubble layout map). This adapter thresholds the mask, labels connected
    components, and emits one clockwise polygon per component. Every component
    gets a distinct ``(panel, bubble, line)`` layout address (design 15 §2.5.6),
    so a real page never collides on a durable locator. The exact output slot
    ordering is model-specific and is not exercised here because the weight is
    not redistributed.

    The mask is the page's *resized copy*, so it is normalized against its own
    dimensions, never the page's: a pixel fraction of the mask is the same
    fraction of the page, which makes the resulting bbox identical at every
    page size and keeps a page below ``COMIC_INPUT_SIZE`` from producing
    coordinates outside ``[0, 1]``.
    """

    mask = np.asarray(output[0], dtype=np.float32)
    if mask.ndim == 4:
        mask = mask[0]
    if mask.ndim == 3:
        mask = mask.max(axis=0)
    binary = (mask > 0.5).astype(np.uint8)
    mask_height, mask_width = binary.shape
    components = _connected_components(np, binary)
    polygons = [_component_polygon(component) for component in components]
    polygons = [polygon for polygon in polygons if len(polygon) >= 3]
    layout = _assign_layout(
        [_component_bbox(polygon) for polygon in polygons]
    )
    regions: list[DetectedRegion] = []
    for polygon, (panel, bubble, line) in zip(polygons, layout):
        normalized = _normalize_component(
            polygon, mask_width=mask_width, mask_height=mask_height
        )
        regions.append(
            DetectedRegion(
                polygon=normalized,
                confidence=1.0,
                panel=panel,
                bubble=bubble,
                line=line,
            )
        )
    return regions


def _normalize_component(
    polygon: tuple[tuple[float, float], ...], *, mask_width: int, mask_height: int
) -> Polygon:
    """Normalize one mask-space component, classifying an invalid region.

    The mask comes from an external model, so a polygon that cannot be a valid
    normalized region is a classified ``InvalidGeometryError``, not a bare
    ``GeometryError`` from the geometry module and never a dropped region.
    """

    try:
        return normalize_polygon(polygon, width=mask_width, height=mask_height)
    except GeometryError as error:
        raise InvalidGeometryError(str(error)) from error


# A horizontal gutter wider than this fraction of the page width separates two
# panels in the same row; a vertical gutter wider than the same fraction of the
# page height separates two bubbles in the same panel.
_GUTTER_FRACTION = 0.12


def _component_bbox(polygon: tuple[tuple[float, float], ...]) -> tuple[float, float, float, float]:
    """Axis-aligned bbox of one component polygon in pixel space."""

    xs = [point[0] for point in polygon]
    ys = [point[1] for point in polygon]
    return (min(xs), min(ys), max(xs), max(ys))


def _band_indices(
    indices: list[int],
    boxes: list[tuple[float, float, float, float]],
    *,
    axis: str,
) -> list[list[int]]:
    """Group box indices into overlap bands along one axis (stable input order)."""

    get_lo = (lambda box: box[1]) if axis == "y" else (lambda box: box[0])
    get_hi = (lambda box: box[3]) if axis == "y" else (lambda box: box[2])
    bands: list[list[int]] = []
    lo: list[float] = []
    hi: list[float] = []
    for index in sorted(indices, key=lambda i: get_lo(boxes[i])):
        box = boxes[index]
        placed = False
        for band_index, band in enumerate(bands):
            if get_lo(box) < hi[band_index] and lo[band_index] < get_hi(box):
                band.append(index)
                hi[band_index] = max(hi[band_index], get_hi(box))
                placed = True
                break
        if not placed:
            bands.append([index])
            lo.append(get_lo(box))
            hi.append(get_hi(box))
    return bands


def _split_by_gap(
    indices: list[int],
    boxes: list[tuple[float, float, float, float]],
    gap: float,
) -> list[list[int]]:
    """Split left-to-right ordered indices at horizontal gaps wider than ``gap``."""

    ordered = sorted(indices, key=lambda i: boxes[i][0])
    clusters: list[list[int]] = []
    current: list[int] = [ordered[0]]
    for index in ordered[1:]:
        if boxes[index][0] - boxes[current[-1]][2] > gap:
            clusters.append(current)
            current = [index]
        else:
            current.append(index)
    clusters.append(current)
    return clusters


def _assign_layout(
    boxes: list[tuple[float, float, float, float]],
) -> list[tuple[int, int, int]]:
    """Assign a unique ``(panel, bubble, line)`` address to each component.

    Panels are identified by banding components into horizontal rows
    (top-to-bottom) and splitting each row into right-to-left panels at wide
    gutters; bubbles repeat the same rule inside a panel; lines run top-to-bottom
    inside a bubble. Every component lands in exactly one address, so two or more
    text components can never share a durable locator.
    """

    if not boxes:
        return []
    page_width = max(box[2] for box in boxes) - min(box[0] for box in boxes) or 1.0
    page_height = max(box[3] for box in boxes) - min(box[1] for box in boxes) or 1.0
    panel_gap = page_width * _GUTTER_FRACTION
    bubble_gap = page_height * _GUTTER_FRACTION

    count = len(boxes)
    panels: list[int] = [0] * count
    bubbles: list[int] = [0] * count
    lines: list[int] = [0] * count

    panel_id = 0
    panel_members: list[list[int]] = []
    for row in _band_indices(list(range(count)), boxes, axis="y"):
        clusters = _split_by_gap(row, boxes, panel_gap)
        # Read panels right-to-left inside a row.
        clusters.sort(key=lambda cluster: max(boxes[i][0] for i in cluster), reverse=True)
        for cluster in clusters:
            for index in cluster:
                panels[index] = panel_id
            panel_members.append(list(cluster))
            panel_id += 1

    bubble_id = 0
    for members in panel_members:
        for row in _band_indices(members, boxes, axis="y"):
            clusters = _split_by_gap(row, boxes, bubble_gap)
            clusters.sort(key=lambda cluster: max(boxes[i][0] for i in cluster), reverse=True)
            for cluster in clusters:
                for line, index in enumerate(sorted(cluster, key=lambda i: boxes[i][1])):
                    bubbles[index] = bubble_id
                    lines[index] = line
                bubble_id += 1

    return list(zip(panels, bubbles, lines))


def _connected_components(np: Any, binary: Any) -> list[Any]:
    """Connected-component labels for a binary mask (positive = text)."""

    # A breadth-first flood fill avoids a scipy/opencv dependency. The count is
    # bounded by the page mask, and each foreground pixel is visited once.
    height, width = binary.shape
    visited = np.zeros_like(binary, dtype=bool)
    components: list[Any] = []
    for start_y in range(height):
        for start_x in range(width):
            if not binary[start_y, start_x] or visited[start_y, start_x]:
                continue
            stack = [(start_y, start_x)]
            pixels: list[tuple[int, int]] = []
            while stack:
                y, x = stack.pop()
                if visited[y, x] or not binary[y, x]:
                    continue
                visited[y, x] = True
                pixels.append((x, y))
                for dy, dx in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                    ny, nx = y + dy, x + dx
                    if 0 <= ny < height and 0 <= nx < width:
                        stack.append((ny, nx))
            if len(pixels) >= 4:
                components.append(pixels)
    return components


def _component_polygon(pixels: list[tuple[int, int]]) -> tuple[tuple[float, float], ...]:
    """A clockwise axis-aligned polygon for one component (pixel space)."""

    xs = [p[0] for p in pixels]
    ys = [p[1] for p in pixels]
    x0, x1 = min(xs), max(xs) + 1
    y0, y1 = min(ys), max(ys) + 1
    return ((float(x0), float(y0)), (float(x1), float(y0)), (float(x1), float(y1)), (float(x0), float(y1)))


class SyntheticDetector:
    """Deterministic detector from a JSON fixture."""

    def __init__(self, fixture_path: Path) -> None:
        self._fixture_path = fixture_path

    def detect(self, image_path: Path) -> DetectorOutput:
        del image_path
        data = load_detector_fixture(self._fixture_path)
        page = data.get("page")
        if not isinstance(page, dict):
            raise OcrError("detector fixture requires a page object")
        width = page.get("width")
        height = page.get("height")
        if not isinstance(width, int) or not isinstance(height, int) or width <= 0 or height <= 0:
            raise OcrError("detector fixture page requires positive integer width/height")
        regions: list[DetectedRegion] = []
        for entry in data.get("regions", []):
            if not isinstance(entry, dict):
                raise OcrError("detector fixture region must be an object")
            polygon_px = entry.get("polygon")
            if not isinstance(polygon_px, list) or len(polygon_px) < 3:
                raise OcrError("detector fixture region requires a polygon")
            polygon = normalize_polygon(
                tuple((float(x), float(y)) for x, y in polygon_px),
                width=width,
                height=height,
            )
            regions.append(
                DetectedRegion(
                    polygon=polygon,
                    confidence=float(entry.get("confidence", 1.0)),
                    panel=int(entry.get("panel", 0)),
                    bubble=int(entry.get("bubble", 0)),
                    line=int(entry.get("line", 0)),
                )
            )
        return DetectorOutput(
            regions=regions,
            width=width,
            height=height,
            reading_direction=data.get("reading_direction", "rtl"),
            source_lang=data.get("source_lang"),
        )


def build_detector(assets: ModelAssets, *, fixture_path: Path | None) -> Detector:
    """Pick the synthetic detector for fixtures, the ONNX detector otherwise."""

    if fixture_path is not None:
        return SyntheticDetector(fixture_path)
    return OnnxComicDetector(assets)
