"""Image pipeline orchestration: repair, typeset, export.

The pipeline owns the order of operations and every classification decision; the
modules stay pure. A flat background is erased by color sampling, a textured one
by LaMa tiles; an untranslated or keyword-blocked block is never added to the
mask, so its original glyphs survive. A missing LaMa weight is a classified pause
(``MissingModelError``), never a color-fill fallback. Typesetting reports overflow,
missing glyphs, long text and vertical punctuation as locatable QA issues.
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable

import numpy as np

from .errors import UnsupportedImageError
from .fonts import FontFamily, resolve_font
from .lama import LamaInpainter, tile_repair
from .masking import block_mask
from .model_assets import LamaRequirement, resolve_lama_files
from .qa import collect_issues
from .sampling import classify_texture, sample_background_color
from .types import ImageBlock, PageInput, QaIssue, RepairDecision, RepairResult, TypesetResult
from .typeset import fit_and_layout
from .writers import write_pdf, write_png, write_webp

__all__ = [
    "Inpainter",
    "load_page",
    "run_export",
    "run_repair_image",
    "run_typeset",
]

Inpainter = Callable[[np.ndarray, np.ndarray], np.ndarray]

# Ink color for typeset text; OCR color extraction is another ticket's concern.
_INK = (20, 20, 20)


def load_page(image_path: Path) -> np.ndarray:
    """Decode one page image as uint8 RGB, classifying an undecodable page."""

    try:
        from PIL import Image

        with Image.open(image_path) as opened:
            return np.array(opened.convert("RGB"), dtype=np.uint8)
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedImageError(str(error)) from error


def _background_of(
    image: np.ndarray,
    page: PageInput,
    block: ImageBlock,
    mask: np.ndarray,
) -> np.ndarray:
    """The background pixels around one block, excluding its text.

    The block polygon is the text region, so its background is the bubble fill
    immediately around it. A ring (dilated mask minus the mask) samples that fill
    without ever reading the text ink; the ring is wide enough that a screentone
    or checkerboard still reads as texture, not as a flat colour.
    """

    ring = _dilate_mask(mask, 6) & ~mask
    if not ring.any():
        return image[~mask]
    return image[ring]


def _dilate_mask(mask: np.ndarray, iterations: int) -> np.ndarray:
    """Iterated 4-neighbour dilation of a boolean mask."""

    for _ in range(iterations):
        padded = np.pad(mask, 1, mode="constant", constant_values=False)
        mask = (
            mask
            | padded[:-2, 1:-1]
            | padded[2:, 1:-1]
            | padded[1:-1, :-2]
            | padded[1:-1, 2:]
        )
    return mask


def _pixel_bbox(page: PageInput, block: ImageBlock) -> tuple[int, int, int, int]:
    bx0, by0, bx1, by1 = block.bbox
    pad = 2
    x0 = max(0, int(bx0 * page.width) - pad)
    y0 = max(0, int(by0 * page.height) - pad)
    x1 = min(page.width, int(bx1 * page.width) + pad)
    y1 = min(page.height, int(by1 * page.height) + pad)
    return x0, y0, x1, y1


def run_repair_image(
    page: PageInput,
    *,
    model_assets_root: Path,
    output_dir: Path | str,
    inpainter: Inpainter | None = None,
) -> RepairResult:
    """Erase every translatable block; protect the untranslated/keyword blocks.

    ``inpainter`` is the tile-level inpainting function. When ``None`` the real
    LaMa ONNX adapter is used and its weights are resolved from the granted
    models root, so a textured block without weights raises ``MissingModelError``
    (the classified pause) instead of a color-fill fallback.
    """

    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    image = load_page(page.image_path)

    # Erase mask: only translatable blocks, so protected text is never touched.
    lama_mask = np.zeros((page.height, page.width), dtype=bool)
    decisions: list[RepairDecision] = []
    for block in page.blocks:
        if block.protected:
            decisions.append(
                RepairDecision(block.locator, "protected", protected=True)
            )
            continue
        region_mask = block_mask(page, block)
        background = _background_of(image, page, block, region_mask)
        texture = classify_texture(background)
        if texture == "flat":
            color = sample_background_color(image, region_mask)
            image[region_mask] = color
            decisions.append(RepairDecision(block.locator, "color", protected=False))
        else:
            lama_mask |= region_mask
            decisions.append(RepairDecision(block.locator, "lama", protected=False))

    if lama_mask.any():
        if inpainter is None:
            weights = resolve_lama_files(LamaRequirement(), model_assets_root)
            inpainter = LamaInpainter(weights)
        image = tile_repair(image, lama_mask, inpainter)

    clean_plate = output_dir / f"clean-plate-{page.image_path.stem}.png"
    write_png(image, clean_plate)
    return RepairResult(
        clean_plate_path=clean_plate,
        decisions=tuple(decisions),
    )


def run_typeset(
    page: PageInput,
    clean_plate_path: Path,
    *,
    font_dir: Path | None,
    output_dir: Path | str,
    require_real: bool = False,
) -> TypesetResult:
    """Render every translation into the clean plate and collect QA issues.

    ``require_real`` forces a real bundled font (the production contract); a
    missing font is a ``FontError`` so the caller pauses instead of drawing tofu
    with the synthetic font. The rendered ink is also written as an uncropped
    full-page mask so QA can detect ink that spilled outside a block region.
    """

    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    image = load_page(clean_plate_path)
    font = resolve_font(font_dir, require_real=require_real)
    ink_mask = np.zeros((page.height, page.width), dtype=bool)
    issues: list = []
    for block in page.blocks:
        if block.protected:
            continue
        x0, y0, x1, y1 = _pixel_bbox(page, block)
        region_width = float(x1 - x0)
        region_height = float(y1 - y0)
        layout = fit_and_layout(
            block,
            font,
            region_width=region_width,
            region_height=region_height,
        )
        issues.extend(collect_issues(block, layout))
        ink_bbox = _render_block(image, font, block, layout, x0, y0, ink_mask)
        if ink_bbox is not None and not _within(ink_bbox, (x0, y0, x1, y1)):
            issues.append(
                QaIssue(
                    block.locator,
                    "OVERFLOW",
                    "rendered glyph ink exceeds the block region",
                )
            )
    rendered = output_dir / f"rendered-{page.image_path.stem}.png"
    mask = output_dir / f"glyph-mask-{page.image_path.stem}.png"
    write_png(image, rendered)
    _write_glyph_mask(ink_mask, mask)
    return TypesetResult(
        rendered_path=rendered,
        mask_path=mask,
        ink_pixels=int(ink_mask.sum()),
        issues=tuple(issues),
    )


def _write_glyph_mask(ink_mask: np.ndarray, path: Path) -> None:
    """Write the uncropped full-page ink mask as a 1-bit grayscale PNG."""

    from PIL import Image

    path.parent.mkdir(parents=True, exist_ok=True)
    Image.fromarray(ink_mask.astype(np.uint8) * 255).save(path, format="PNG")
    if not path.is_file() or path.stat().st_size == 0:
        raise UnsupportedImageError(f"glyph mask produced no bytes at {path}")


def _within(bbox: tuple[int, int, int, int], region: tuple[int, int, int, int]) -> bool:
    """True when ``bbox`` (x0, y0, x1, y1) lies entirely inside ``region``."""

    bx0, by0, bx1, by1 = bbox
    rx0, ry0, rx1, ry1 = region
    return bx0 >= rx0 and by0 >= ry0 and bx1 <= rx1 and by1 <= ry1


def _render_block(
    image: np.ndarray,
    font: FontFamily,
    block: ImageBlock,
    layout: "object",
    x0: int,
    y0: int,
    ink_mask: np.ndarray,
) -> tuple[int, int, int, int] | None:
    """Paste the text layer; return the real ink bounding box placed.

    Each glyph is rendered in its own cell: horizontal runs render line by line,
    vertical runs render one glyph per vertical cell (never a whole column pasted
    once per character, which duplicated a horizontal line and spilled sideways).
    """

    if layout.font_size <= 0:
        return None
    ink_boxes: list[tuple[int, int, int, int]] = []

    if block.writing_mode.startswith("vertical"):
        column_width = int(round(font.glyph_advance("国", layout.font_size)))
        line_height = int(round(font.line_height(layout.font_size)))
        # Columns are written right-to-left; the rightmost column is last in the
        # wrap order, so the first cursor is at the right edge.
        cursor_x = x0 + len(layout.lines) * column_width - column_width
        for column in layout.lines:
            top = y0
            for char in column:
                glyph = font.render_text(char, layout.font_size)
                box = _paste_ink(
                    image, glyph, int(round(cursor_x)), int(round(top)), ink_mask
                )
                if box is not None:
                    ink_boxes.append(box)
                top += line_height
            cursor_x -= column_width
    else:
        cursor_y = y0
        for line in layout.lines:
            glyph = font.render_text(line, layout.font_size)
            box = _paste_ink(image, glyph, x0, int(round(cursor_y)), ink_mask)
            if box is not None:
                ink_boxes.append(box)
            cursor_y += int(round(font.line_height(layout.font_size)))

    if not ink_boxes:
        return None
    return (
        min(box[0] for box in ink_boxes),
        min(box[1] for box in ink_boxes),
        max(box[2] for box in ink_boxes),
        max(box[3] for box in ink_boxes),
    )


def _paste_ink(
    image: np.ndarray,
    glyph: "object",
    x: int,
    y: int,
    ink_mask: np.ndarray | None = None,
) -> tuple[int, int, int, int] | None:
    """Overlay one grayscale glyph image as ink; return the placed ink bounds.

    The returned bounds are the glyph's own ink bounding box translated to page
    coordinates (clipped to the page), so the caller can detect a spill. When
    ``ink_mask`` is given, the same ink pixels are recorded there for the
    uncropped glyph-mask artifact.
    """

    if glyph is None:
        return None
    mask = np.asarray(glyph)
    if mask.ndim == 2:
        alpha = (mask > 0).astype(np.uint8)
    else:
        alpha = (mask[..., 3] > 0).astype(np.uint8)
    height, width = alpha.shape
    py0 = max(0, y)
    px0 = max(0, x)
    py1 = min(image.shape[0], y + height)
    px1 = min(image.shape[1], x + width)
    if py1 <= py0 or px1 <= px0:
        return None
    region = image[py0:py1, px0:px1]
    alpha_crop = alpha[py0 - y : py1 - y, px0 - x : px1 - x] > 0
    region[alpha_crop] = _INK
    if ink_mask is not None:
        ink_mask[py0:py1, px0:px1] |= alpha_crop
    # The placed ink bounds in page coordinates, clipped to the visible page.
    rows = np.any(alpha_crop, axis=1)
    cols = np.any(alpha_crop, axis=0)
    if not rows.any() or not cols.any():
        return None
    return (
        px0 + int(np.argmax(cols)),
        py0 + int(np.argmax(rows)),
        px0 + int(len(cols) - np.argmax(cols[::-1])),
        py0 + int(len(rows) - np.argmax(rows[::-1])),
    )


def run_export(
    rendered_path: Path,
    output_format: str,
    output_dir: Path | str,
) -> Path:
    """Write the rendered page as png, webp or pdf and return the path."""

    output_dir = Path(output_dir)
    image = load_page(rendered_path)
    if output_format == "png":
        return write_png(image, output_dir / "comic.png")
    if output_format == "webp":
        return write_webp(image, output_dir / "comic.webp")
    if output_format == "pdf":
        return write_pdf([image], output_dir / "comic.pdf")
    raise UnsupportedImageError(f"unsupported image output format {output_format!r}")
