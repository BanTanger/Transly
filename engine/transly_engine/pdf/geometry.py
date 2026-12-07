"""Upright-page geometry: CropBox, rotation and normalized coordinates.

The PDF page may carry a non-zero CropBox and a ``/Rotate`` value. This module
applies both to produce the upright canvas (top-left origin) and the point-based
normalization used everywhere downstream. Normalization is over PDF points, so a
render scale or DPI change never moves a stored coordinate; only the CropBox and
rotation affect it.
"""

from __future__ import annotations

from transly_engine.ocr.types import Bbox, Point, Polygon

__all__ = [
    "ROTATIONS",
    "bbox_of_polygon",
    "mediabox_to_cropbox_upright",
    "normalize_rect",
    "rotate_to_upright",
    "upright_dimensions",
    "upright_to_source",
]

ROTATIONS = (0, 90, 180, 270)


def upright_dimensions(
    cropbox: tuple[float, float, float, float], rotation: int
) -> tuple[float, float]:
    """The page width/height after applying the CropBox and rotation.

    ``cropbox`` is ``(x0, y0, x1, y1)`` in PDF points (bottom-left origin).
    ``rotation`` is the page ``/Rotate``; 90 and 270 swap the axes.
    """

    width = cropbox[2] - cropbox[0]
    height = cropbox[3] - cropbox[1]
    if rotation % 180 == 90:
        return height, width
    return width, height


def normalize_rect(
    x0: float,
    top: float,
    x1: float,
    bottom: float,
    width: float,
    height: float,
) -> Bbox:
    """Normalize a top-left-origin rectangle to ``[0, 1]`` on the upright page."""

    if width <= 0 or height <= 0:
        raise ValueError("upright page width/height must be positive")
    return (
        x0 / width,
        top / height,
        x1 / width,
        bottom / height,
    )


def rotate_to_upright(
    point: tuple[float, float],
    cropbox: tuple[float, float, float, float],
    rotation: int,
) -> Point:
    """Map one PDF point (bottom-left origin) into the upright top-left canvas.

    Returns an absolute upright coordinate in PDF points; the caller divides by
    the upright dimensions to normalize. Only the four admitted rotations are
    accepted, so an unlisted ``/Rotate`` is rejected instead of silently
    mis-mapped.
    """

    if rotation % 90 != 0 or rotation not in ROTATIONS:
        raise ValueError(f"unsupported page rotation {rotation}")
    cx0, cy0, cx1, cy1 = cropbox
    crop_w = cx1 - cx0
    crop_h = cy1 - cy0
    x, y = point[0] - cx0, point[1] - cy0
    if rotation == 0:
        ux, uy = x, crop_h - y
    elif rotation == 90:
        # 90 clockwise: the content x axis becomes the upright y axis and the
        # content y axis becomes the upright x axis, a pure axis swap. pdfium
        # and pdfplumber both render a point at this transposed position, so the
        # translation must be drawn there, not reflected to the opposite side.
        ux, uy = y, x
    elif rotation == 180:
        ux, uy = crop_w - x, y
    else:  # 270
        # 270 clockwise (90 counter-clockwise): both axes reflect around the
        # opposite crop edges, so the content top-left lands at the upright
        # bottom-left, matching the rendered ink.
        ux, uy = crop_h - y, crop_w - x
    return (ux, uy)


def upright_to_source(
    point: tuple[float, float],
    cropbox: tuple[float, float, float, float],
    rotation: int,
) -> Point:
    """Inverse of :func:`rotate_to_upright`: upright point back to CropBox space.

    Returns CropBox-relative coordinates ``(0..crop_w, 0..crop_h)`` in the
    bottom-left origin used by the page content stream; the PDF assembly draws
    the translated glyph layer in this space.
    """

    if rotation % 90 != 0 or rotation not in ROTATIONS:
        raise ValueError(f"unsupported page rotation {rotation}")
    crop_w = cropbox[2] - cropbox[0]
    crop_h = cropbox[3] - cropbox[1]
    ux, uy = point
    if rotation == 0:
        x, y = ux, crop_h - uy
    elif rotation == 90:
        x, y = uy, ux
    elif rotation == 180:
        x, y = crop_w - ux, uy
    else:  # 270
        x, y = crop_w - uy, crop_h - ux
    return (x, y)


def mediabox_to_cropbox_upright(
    point: Point,
    mediabox: Bbox,
    cropbox: Bbox,
    rotation: int,
) -> Point:
    """Map a pdfplumber word corner to the renderer's upright CropBox frame.

    pdfplumber applies the page ``/Rotate`` about the MediaBox center, while
    pdfium (and therefore :func:`rotate_to_upright` and ``render.py``) rotates
    about the CropBox center, so a point is round-tripped through content space
    to re-apply the rotation about the CropBox. pdfplumber also reports its word
    corners in an upright frame whose origin is its own MediaBox corner, so that
    origin is subtracted before the round trip: a non-zero MediaBox origin must
    cancel exactly rather than re-add as a raw offset (it only cancels by luck at
    ``(0, 0)``). ``point`` and the returned value are both top-left-origin
    coordinates.
    """

    mx0, my0, _mx1, _my1 = mediabox
    if rotation % 180 == 90:
        # pdfplumber swaps the axes for quarter turns, so its upright MediaBox
        # origin is ``(my0, -mx0)``: the x and y axes trade places and the y axis
        # is inverted.
        mb_x0, mb_top = my0, -mx0
    else:
        mb_x0, mb_top = mx0, -my0
    upright = (point[0] - mb_x0, point[1] - mb_top)
    content = upright_to_source(upright, mediabox, rotation)
    absolute = (content[0] + mediabox[0], content[1] + mediabox[1])
    return rotate_to_upright(absolute, cropbox, rotation)


def bbox_of_polygon(polygon: Polygon) -> Bbox:
    """Axis-aligned bounding box of a normalized polygon."""

    xs = [point[0] for point in polygon]
    ys = [point[1] for point in polygon]
    return (min(xs), min(ys), max(xs), max(ys))
