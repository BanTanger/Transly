"""PDF adapter: real render/extract (pypdfium2/pdfplumber) → translate → assemble.

The end-to-end route runs the delivered ``render``/``extract`` stages, translates
the assembled sentences, then assembles the translated PDF with pypdf (the
``typeset``/``export`` stages) so ``routes`` names only the steps that actually
ran. A scanned/mixed page without OCR weights raises through the product pipeline
and the adapter stops before the typeset/export stages it cannot run.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from transly_engine.pdf import run_render_pages
from transly_engine.pdf.export import run_assemble_pdf
from transly_engine.pdf.errors import DependencyError, UnsupportedPdfError

from .base import EExecutionError, EInputError, corpus_sample_dir, translate_segments

__all__ = ["PdfAdapter"]

# The design renders PDF pages at 216 dpi; 216/72 == 3 exactly, so point
# coordinates map to golden pixel coordinates by a factor of three.
_POINTS_TO_216DPI = 3.0


class PdfAdapter:
    feature = "pdf"

    def prepare(self, manifest: dict, work_dir: Path) -> dict:
        primary = [i for i in manifest.get("inputs", []) if i.get("role") == "primary"]
        if not primary:
            raise EInputError("pdf sample lacks a primary document")
        pdf_path = corpus_sample_dir(manifest) / primary[0]["path"]
        if not pdf_path.is_file():
            raise EInputError(f"pdf document missing: {pdf_path}")
        return {
            "pdf_path": pdf_path,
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

        render_result = None
        if injected is not None:
            segments = injected
            routes = ["gold_text", "translate"]
            pages = []
        else:
            try:
                render_result = run_render_pages(
                    prepared["pdf_path"],
                    work_dir / "render",
                    model_assets_root=Path("."),
                )
            except (DependencyError, UnsupportedPdfError) as error:
                raise EExecutionError(
                    f"pdf render/extract unavailable: {type(error).__name__}: {error}"
                ) from error
            except Exception as error:  # noqa: BLE001 - classify PDF failures
                raise EExecutionError(
                    f"pdf render/extract unavailable: {type(error).__name__}: {error}"
                ) from error
            segments = [
                {
                    "segment_id": segment.origin_key,
                    "source_text": segment.source_text,
                    "blocks": [block.locator for block in segment.blocks],
                }
                for segment in render_result.segments
                if segment.source_text.strip()
            ]
            pages = [
                {"page_index": page.page_index, "class": str(page.page_class)}
                for page in render_result.pages
            ]
            routes = ["render", "extract", "translate"]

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

        # Assemble the translated PDF: the typeset (glyph overlay) + export stages.
        translated_pdf: str | None = None
        if render_result is not None:
            translation_map = _translation_map(segments, translations)
            try:
                translated_pdf = str(
                    run_assemble_pdf(
                        prepared["pdf_path"],
                        render_result.pages,
                        translation_map,
                        work_dir,
                    )
                )
                routes = routes + ["typeset", "export"]
            except (DependencyError, UnsupportedPdfError) as error:
                raise EExecutionError(
                    f"pdf assemble unavailable: {type(error).__name__}: {error}"
                ) from error

        return {
            "manifest": manifest,
            "source_lang": prepared["source_lang"],
            "target_lang": prepared["target_lang"],
            "quality": quality,
            "variant": variant,
            "routes": routes,
            "segments": segments,
            "translations": translations,
            "pages": pages,
            "translated_pdf": translated_pdf,
            "render_result": render_result,
        }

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

        regions = []
        render_result = execution.get("render_result")
        if render_result is not None:
            for page in render_result.pages:
                width_px = int(round(page.upright_width * _POINTS_TO_216DPI))
                height_px = int(round(page.upright_height * _POINTS_TO_216DPI))
                for block in page.text_blocks:
                    regions.append(
                        {
                            "block_id": block.locator,
                            "source_block": block.locator,
                            "page_index": block.page_index,
                            "polygon": [list(point) for point in block.polygon],
                            "placement_polygon_px": _bbox_to_pixels(
                                block.bbox, width_px, height_px
                            ),
                            "min_font_px": None,
                            "direction": block.writing_mode,
                        }
                    )

        artifacts = []
        if execution.get("translated_pdf"):
            pdf_path = work_dir / execution["translated_pdf"]
            artifacts.append(
                {
                    "path": execution["translated_pdf"],
                    "media_type": "application/pdf",
                    "sha256": hashlib.sha256(pdf_path.read_bytes()).hexdigest(),
                }
            )
        # Retain a readable projection of the render classification.
        summary_path = work_dir / "translated.json"
        summary_path.write_text(
            json.dumps(
                {"pages": execution["pages"], "segments": len(segments)},
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )

        return {
            "document": {"pipeline": "pdf", "id": execution["manifest"]["id"]},
            "segments": segments,
            "subtitle_cues": [],
            "regions": regions,
            "web_units": [],
            "asr": None,
            "routes": execution["routes"],
            "artifacts": artifacts,
            "warnings": [],
        }


def _translation_map(
    segments: list[dict[str, Any]], translations: list[dict[str, Any]]
) -> dict[str, str]:
    """Map each block locator to its owning segment's translated text."""

    by_segment = {t["segment_id"]: t["text"] for t in translations}
    result: dict[str, str] = {}
    for segment in segments:
        text = by_segment.get(segment["segment_id"], "")
        for locator in segment.get("blocks", []):
            result[locator] = text
    return result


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
