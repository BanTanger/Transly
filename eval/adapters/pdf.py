"""PDF adapter: real render/extract (pypdfium2/pdfplumber) → translate → assemble."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from transly_engine.pdf import run_render_pages

from .base import EExecutionError, EInputError, corpus_sample_dir, translate_segments

__all__ = ["PdfAdapter"]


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

        if injected is not None:
            segments = injected
            routes = ["gold_text", "translate", "typeset", "export"]
            pages = []
        else:
            try:
                result = run_render_pages(
                    prepared["pdf_path"],
                    work_dir / "render",
                    model_assets_root=Path("."),
                )
            except Exception as error:  # noqa: BLE001 - classify PDF failures
                raise EExecutionError(
                    f"pdf render/extract unavailable: {type(error).__name__}: {error}"
                ) from error
            segments = [
                {"segment_id": segment.origin_key, "source_text": segment.source_text}
                for segment in result.segments
                if segment.source_text.strip()
            ]
            pages = [
                {"page_index": page.page_index, "class": str(page.page_class)}
                for page in result.pages
            ]
            routes = ["render", "extract", "translate", "typeset", "export"]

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
            "pages": pages,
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
        artifact_path = work_dir / "translated.json"
        artifact_path.write_text(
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
            "regions": [],
            "web_units": [],
            "asr": None,
            "routes": execution["routes"],
            "artifacts": [
                {
                    "path": "translated.json",
                    "media_type": "application/json",
                    "sha256": hashlib.sha256(artifact_path.read_bytes()).hexdigest(),
                }
            ],
            "warnings": [],
        }
