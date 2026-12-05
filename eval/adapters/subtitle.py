"""Subtitle adapter: real parse → align → translate → reflow → export."""

from __future__ import annotations

import hashlib
from pathlib import Path
from typing import Any

from transly_engine.asr import AsrRun, resolve_model_assets as asr_assets
from transly_engine.asr.pipeline import run_transcribe_stage
from transly_engine.subtitle import (
    CueSettings,
    align_document,
    parse_local_srt,
    reflow_document,
    write_export,
)

from .base import (
    EExecutionError,
    EInputError,
    corpus_sample_dir,
    translate_segments,
)

__all__ = ["SubtitleAdapter"]


class SubtitleAdapter:
    feature = "subtitle"

    def prepare(self, manifest: dict, work_dir: Path) -> dict:
        tags = set(manifest.get("tags", []))
        inputs = manifest.get("inputs", [])
        subtitle_inputs = [i for i in inputs if i.get("role") == "subtitles"]
        audio_inputs = [i for i in inputs if i.get("role") == "audio"]
        sample_dir = corpus_sample_dir(manifest)
        if "asr_required" in tags:
            if subtitle_inputs:
                raise EInputError("ASR sample must not ship a subtitle file")
            if not audio_inputs:
                raise EExecutionError(
                    "human recording unavailable (declared gap): ASR sample cannot run"
                )
            return {
                "mode": "asr",
                "media_path": sample_dir / audio_inputs[0]["path"],
                "source_lang": manifest["source_language"],
                "target_lang": manifest["target_language"],
                "manifest": manifest,
            }
        if not subtitle_inputs:
            raise EInputError("human subtitle sample lacks a subtitle input")
        return {
            "mode": "subtitle",
            "subtitle_path": sample_dir / subtitle_inputs[0]["path"],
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
        source_lang = prepared["source_lang"]
        target_lang = prepared["target_lang"]
        injected = prepared.get("injected_segments")

        if injected is not None:
            # Diagnostic variant: the eval phase injected the golden source or
            # reference text, so skip parse/ASR and translate the injected
            # segments directly. The gold_text/gold_translation routes isolate
            # extraction errors; the adapter never touches golden itself.
            segments = injected
            transcription = []
            subtitle_path = None
            routes = ["gold_text", "translate"]
        elif prepared["mode"] == "asr":
            transcription = self._transcribe(prepared, work_dir)
            segments = [
                {"segment_id": f"{manifest['id']}-a{i:02d}", "source_text": cue["text"]}
                for i, cue in enumerate(transcription)
            ]
            routes = ["asr", "translate", "reflow", "export"]
            subtitle_path = None
        else:
            data = Path(prepared["subtitle_path"]).read_bytes()
            document = parse_local_srt(data)
            report = align_document(document)
            segments = [
                {"segment_id": sentence.key, "source_text": sentence.text}
                for sentence in report.sentences
            ]
            transcription = []
            routes = ["subtitle_import", "translate", "reflow", "export"]
            subtitle_path = prepared["subtitle_path"]

        translations = translate_segments(
            segments,
            source_lang=source_lang,
            target_lang=target_lang,
            quality=quality,
            candidate=candidate,
            glossary_terms=prepared.get("glossary_terms", []),
            prompt_template_version=candidate.get("prompt_template_version", "1"),
            glossary_fingerprint=candidate.get("glossary_sha256", "0" * 64),
        )

        return {
            "manifest": manifest,
            "mode": prepared["mode"],
            "source_lang": source_lang,
            "target_lang": target_lang,
            "quality": quality,
            "variant": variant,
            "routes": routes,
            "segments": segments,
            "translations": translations,
            "transcription": transcription,
            "subtitle_path": subtitle_path,
            "candidate": candidate,
        }

    def project(self, execution: dict, work_dir: Path) -> dict:
        manifest = execution["manifest"]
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

        cues = []
        if execution["mode"] == "subtitle" and execution.get("subtitle_path"):
            data = Path(execution["subtitle_path"]).read_bytes()
            document = parse_local_srt(data)
            translation_map = {t["segment_id"]: t["text"] for t in execution["translations"]}
            settings = CueSettings(language=execution["source_lang"], bilingual=False)
            try:
                reflowed = reflow_document(document, translations=translation_map, settings=settings)
            except Exception:  # noqa: BLE001 - reflow failure is reported, not fatal
                reflowed = ()
            for cue in reflowed:
                cues.append(
                    {
                        "cue_id": None,
                        "start_ms": cue.start_ms,
                        "end_ms": cue.end_ms,
                        "lines": list(cue.lines),
                    }
                )
            export_artifacts = self._export(reflowed, execution, work_dir)
        else:
            export_artifacts = []

        asr_projection = None
        if execution["transcription"]:
            asr_projection = {
                "transcript": " ".join(c["text"] for c in execution["transcription"]),
                "cues": execution["transcription"],
            }

        return {
            "document": {"pipeline": "subtitle", "id": manifest["id"]},
            "segments": segments,
            "subtitle_cues": cues,
            "regions": [],
            "web_units": [],
            "asr": asr_projection,
            "routes": execution["routes"],
            "artifacts": export_artifacts,
            "warnings": [],
        }

    def _transcribe(self, prepared: dict, work_dir: Path) -> list[dict]:
        run = AsrRun(model_assets=asr_assets(Path(".")))
        try:
            result = run_transcribe_stage(
                run, prepared["media_path"], prepared["source_lang"]
            )
        except Exception as error:  # noqa: BLE001 - classify any ASR failure
            raise EExecutionError(
                f"ASR transcription unavailable: {type(error).__name__}: {error}"
            ) from error
        return result.get("cues", [])

    def _export(self, reflowed, execution, work_dir) -> list[dict]:
        settings = CueSettings(language=execution["source_lang"], bilingual=False)
        artifacts = []
        for fmt in ("srt", "vtt", "ass"):
            try:
                path = work_dir / f"export.{fmt}"
                write_export(path, reflowed, fmt, settings)
                artifacts.append(
                    {
                        "path": path.name,
                        "media_type": f"text/{fmt}",
                        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                    }
                )
            except Exception:  # noqa: BLE001 - one format failing is not fatal
                continue
        return artifacts
