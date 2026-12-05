"""Comic adapter: real OCR → order → translate → repair/typeset/export."""

from __future__ import annotations

import hashlib
from pathlib import Path
from typing import Any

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

        if injected is not None:
            segments = injected
            routes = ["gold_text", "translate", "typeset", "export"]
            ocr_blocks = []
        else:
            try:
                result = run_ocr(prepared["image_path"], model_assets=resolve_model_assets(Path(".")))
            except Exception as error:  # noqa: BLE001 - classify OCR failures
                raise EExecutionError(
                    f"comic OCR unavailable: {type(error).__name__}: {error}"
                ) from error
            segments = [
                {"segment_id": block.locator, "source_text": block.source_text}
                for block in result.blocks
                if block.source_text.strip()
            ]
            ocr_blocks = [
                {
                    "block_id": block.locator,
                    "source_text": block.source_text,
                    "polygon": _polygon_points(block.polygon),
                }
                for block in result.blocks
            ]
            routes = ["ocr", "translate", "repair", "typeset", "export"]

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

        return {
            "manifest": manifest,
            "source_lang": prepared["source_lang"],
            "target_lang": prepared["target_lang"],
            "quality": quality,
            "variant": variant,
            "routes": routes,
            "segments": segments,
            "translations": translations,
            "ocr_blocks": ocr_blocks,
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
        regions = [
            {
                "block_id": block["block_id"],
                "polygon": block["polygon"],
                "source_block": block["block_id"],
            }
            for block in execution["ocr_blocks"]
        ]
        return {
            "document": {"pipeline": "comic", "id": execution["manifest"]["id"]},
            "segments": segments,
            "subtitle_cues": [],
            "regions": regions,
            "web_units": [],
            "asr": None,
            "routes": execution["routes"],
            "artifacts": [],
            "warnings": [],
        }


def _polygon_points(polygon) -> list[list[float]]:
    if hasattr(polygon, "points"):
        return [[float(x), float(y)] for x, y in polygon.points]
    if isinstance(polygon, (list, tuple)):
        return [[float(x), float(y)] for x, y in polygon]
    return []
