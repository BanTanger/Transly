"""Comic adapter: real OCR → order → translate → repair/typeset/export.

The end-to-end route runs the delivered comic detector/recognizer, translates the
page, then erases (color sampling or LaMa), re-renders CJK and exports the final
image. ``routes`` names only the stages that actually ran: when OCR weights are
missing the adapter stops at OCR and never claims the repair/typeset/export steps.
"""

from __future__ import annotations

import hashlib
from pathlib import Path
from typing import Any

from transly_engine.image import run_export, run_repair_image, run_typeset
from transly_engine.image.types import ImageBlock, PageInput
from transly_engine.ocr import resolve_model_assets, run_ocr

from .base import EExecutionError, EInputError, corpus_sample_dir, translate_segments

__all__ = ["ComicAdapter"]


class ComicAdapter:
    feature = "comic"

    def prepare(self, manifest: dict, work_dir: Path) -> dict:
        primary = [i for i in manifest.get("inputs", []) if i.get("role") == "primary"]
        if not primary:
            raise EInputError("comic sample lacks a primary image")
        image_path = corpus_sample_dir(manifest) / primary[0]["path"]
        if not image_path.is_file():
            raise EInputError(f"comic image missing: {image_path}")
        return {
            "image_path": image_path,
            "source_lang": manifest["source_language"],
            "target_lang": manifest["target_language"],
            "manifest": manifest,
        }

    def execute(
        self,
        prepared: dict,
        candidate: dict,
        quality: str,
        variant: str,
        work_dir: Path,
    ) -> dict:
        manifest = prepared["manifest"]
        injected = prepared.get("injected_segments")

        ocr_blocks = []
        if injected is not None:
            segments = injected
            routes = ["gold_text", "translate"]
        else:
            try:
                result = run_ocr(
                    prepared["image_path"],
                    model_assets=resolve_model_assets(Path(".")),
                )
            except Exception as error:  # noqa: BLE001 - classify OCR failures
                raise EExecutionError(
                    f"comic OCR unavailable: {type(error).__name__}: {error}"
                ) from error
            segments = [
                {"segment_id": block.locator, "source_text": block.source_text}
                for block in result.blocks
                if block.source_text.strip()
            ]
            ocr_blocks = list(result.blocks)
            routes = ["ocr", "translate"]

        translations = translate_segments(
            segments,
            source_lang=prepared["source_lang"],
            target_lang=prepared["target_lang"],
            quality=quality,
            candidate=candidate,
            glossary_terms=[],
            prompt_template_version=candidate.get("prompt_template_version", "1"),
            glossary_fingerprint=candidate.get("glossary_sha256", "0" * 64),
        )

        regions: list[dict] = []
        artifacts: list[dict] = []
        if ocr_blocks:
            regions, artifacts = self._repair_typeset_export(
                prepared, ocr_blocks, translations, work_dir
            )
            routes = routes + ["repair", "typeset", "export"]

        return {
            "manifest": manifest,
            "source_lang": prepared["source_lang"],
            "target_lang": prepared["target_lang"],
            "quality": quality,
            "variant": variant,
            "routes": routes,
            "segments": segments,
            "translations": translations,
            "regions": regions,
            "artifacts": artifacts,
        }

    def _repair_typeset_export(
        self,
        prepared: dict,
        ocr_blocks: list,
        translations: list[dict],
        work_dir: Path,
    ) -> tuple[list[dict], list[dict]]:
        """Run the delivered erase → typeset → export stages on one comic page.

        Raises ``EExecutionError`` when a required model weight or font is
        missing, so the adapter stops before the unexecuted steps.
        """

        tr_by_id = {t["segment_id"]: t["text"] for t in translations}
        image_blocks = [
            ImageBlock(
                locator=block.locator,
                source_text=block.source_text,
                translation=tr_by_id.get(block.locator, ""),
                polygon=block.polygon,
                bbox=block.bbox,
                writing_mode=block.writing_mode,
            )
            for block in ocr_blocks
        ]

        from PIL import Image

        with Image.open(prepared["image_path"]) as opened:
            width, height = opened.size
        page = PageInput(prepared["image_path"], width, height, tuple(image_blocks))

        try:
            repair = run_repair_image(
                page,
                model_assets_root=Path("."),
                output_dir=work_dir / "repair",
            )
            typeset = run_typeset(
                page,
                repair.clean_plate_path,
                font_dir=None,
                output_dir=work_dir / "typeset",
            )
            exported = run_export(typeset.rendered_path, "png", work_dir / "export")
        except Exception as error:  # noqa: BLE001 - MissingModelError/DependencyError etc.
            raise EExecutionError(
                f"comic repair/typeset/export unavailable: "
                f"{type(error).__name__}: {error}"
            ) from error

        per_block_masks = _crop_glyph_masks(
            typeset.mask_path, ocr_blocks, width, height, work_dir
        )
        regions = []
        for block in ocr_blocks:
            regions.append(
                {
                    "block_id": block.locator,
                    "source_block": block.locator,
                    "polygon": [list(point) for point in block.polygon],
                    "placement_polygon_px": _bbox_to_pixels(block.bbox, width, height),
                    "glyph_mask": per_block_masks.get(block.locator),
                }
            )
        exported_abs = Path(exported)
        artifacts = [
            {
                "path": str(exported_abs.relative_to(work_dir)),
                "media_type": "image/png",
                "sha256": hashlib.sha256(exported_abs.read_bytes()).hexdigest(),
            }
        ]
        return regions, artifacts

    def project(self, execution: dict, work_dir: Path) -> dict:
        translations_by_id = {t["segment_id"]: t for t in execution["translations"]}
        segments = []
        for segment in execution["segments"]:
            tr = translations_by_id.get(segment["segment_id"])
            segments.append(
                {
                    "segment_id": segment["segment_id"],
                    "source_text": segment["source_text"],
                    "translations": [tr["text"]] if tr else [],
                }
            )
        return {
            "document": {"pipeline": "comic", "id": execution["manifest"]["id"]},
            "segments": segments,
            "subtitle_cues": [],
            "regions": execution["regions"],
            "web_units": [],
            "asr": None,
            "routes": execution["routes"],
            "artifacts": execution["artifacts"],
            "warnings": [],
        }


def _bbox_to_pixels(
    bbox: tuple[float, float, float, float], width: int, height: int
) -> list[list[float]]:
    x0, y0, x1, y1 = bbox
    return [
        [x0 * width, y0 * height],
        [x1 * width, y0 * height],
        [x1 * width, y1 * height],
        [x0 * width, y1 * height],
    ]


def _crop_glyph_masks(
    mask_path: Path,
    ocr_blocks: list,
    width: int,
    height: int,
    work_dir: Path,
) -> dict[str, str]:
    """Crop the full-page glyph mask into per-block masks aligned to the golden
    ``allowed_ink_mask`` grids so the overflow metric compares like-sized rasters."""

    from PIL import Image

    import numpy as np

    try:
        full = np.asarray(Image.open(mask_path).convert("L"))
    except OSError:
        return {}
    result: dict[str, str] = {}
    for block in ocr_blocks:
        x0, y0, x1, y1 = block.bbox
        px0 = max(0, int(x0 * width))
        py0 = max(0, int(y0 * height))
        px1 = min(width, int(x1 * width) + 1)
        py1 = min(height, int(y1 * height) + 1)
        if px1 <= px0 or py1 <= py0:
            continue
        crop = full[py0:py1, px0:px1]
        rel = f"glyph-{_safe(block.locator)}.png"
        Image.fromarray(crop).save(work_dir / rel, format="PNG")
        result[block.locator] = rel
    return result


def _safe(locator: str) -> str:
    return locator.replace(":", "-").replace("/", "-")
