"""Web adapter: real offline Trafilatura extraction → translate → export."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from transly_engine.web.errors import BrowserNotFoundError
from transly_engine.web.pipeline import FetchedPage, run_extract_web

from .base import EExecutionError, EInputError, corpus_sample_dir, translate_segments

__all__ = ["WebAdapter"]


class WebAdapter:
    feature = "web"

    def prepare(self, manifest: dict, work_dir: Path) -> dict:
        inputs = manifest.get("inputs", [])
        primary = [i for i in inputs if i.get("role") == "primary"]
        rendered = [i for i in inputs if i.get("role") == "rendered_dom"]
        if not primary:
            raise EInputError("web sample lacks a primary html input")
        html_path = corpus_sample_dir(manifest) / primary[0]["path"]
        if not html_path.is_file():
            raise EInputError(f"web html missing: {html_path}")
        return {
            "html_path": html_path,
            "rendered_dom": corpus_sample_dir(manifest) / rendered[0]["path"] if rendered else None,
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
            # Diagnostic variant: the eval phase injected the golden source or
            # reference text, so skip the Trafilatura extraction and translate
            # the injected segments directly.
            segments = injected
            units: list[dict] = []
            routes = ["gold_text", "translate"]
        else:
            html_bytes = prepared["html_path"].read_bytes()
            html = html_bytes.decode("utf-8", errors="replace")
            rendered_dom = prepared["rendered_dom"]

            def fetch_html(url: str) -> FetchedPage:
                return FetchedPage(url=url, html=html)

            def render(url: str) -> str:
                if rendered_dom is not None and rendered_dom.is_file():
                    return rendered_dom.read_text(encoding="utf-8", errors="replace")
                raise BrowserNotFoundError(
                    f"no offline renderer for {manifest['id']} (browser unavailable)"
                )

            try:
                document = run_extract_web(
                    f"urn:transly:corpus:{manifest['id']}",
                    fetch_html=fetch_html,
                    render=render,
                )
            except BrowserNotFoundError as error:
                raise EExecutionError(str(error)) from error
            except Exception as error:  # noqa: BLE001 - classify extraction failures
                raise EExecutionError(
                    f"web extraction failed: {type(error).__name__}: {error}"
                ) from error

            segments = [
                {"segment_id": f"{manifest['id']}-w{unit.ordinal:02d}", "source_text": unit.text}
                for unit in document.units
                if unit.kind != "image" and unit.text.strip()
            ]
            units = [unit.as_dict() for unit in document.units]
            routes = ["extract", "translate", "export"]

        translations = translate_segments(
            segments,
            source_lang=prepared["source_lang"],
            target_lang=prepared["target_lang"],
            quality=quality,
            candidate=candidate,
            glossary_terms=prepared.get("glossary_terms", []),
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
            "units": units,
            "segments": segments,
            "translations": translations,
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
        web_units = [
            {
                "unit_id": f"{execution['manifest']['id']}-w{unit['ordinal']:02d}",
                "text": unit.get("text", ""),
                "label": "body" if unit.get("kind") != "image" else "boilerplate",
                "ordinal": unit.get("ordinal"),
                "dom_path": unit.get("dom_path"),
            }
            for unit in execution["units"]
        ]
        artifacts = []
        if execution["units"]:
            artifact_path = work_dir / "export.json"
            artifact_path.write_text(
                json.dumps({"units": execution["units"]}, ensure_ascii=False, indent=2),
                encoding="utf-8",
            )
            artifacts = [
                {
                    "path": "export.json",
                    "media_type": "application/json",
                    "sha256": hashlib.sha256(artifact_path.read_bytes()).hexdigest(),
                }
            ]
        return {
            "document": {"pipeline": "web", "id": execution["manifest"]["id"]},
            "segments": segments,
            "subtitle_cues": [],
            "regions": [],
            "web_units": web_units,
            "asr": None,
            "routes": execution["routes"],
            "artifacts": artifacts,
            "warnings": [],
        }
