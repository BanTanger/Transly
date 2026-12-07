"""Adapter tests (T27): routing, fingerprints, exit codes and offline classification."""

import json
from pathlib import Path

import pytest

from adapters import ADAPTERS, ComicAdapter, PdfAdapter, SubtitleAdapter, WebAdapter
from adapters.base import (
    EExecutionError,
    EInputError,
    execution_fingerprint,
    input_fingerprint,
    translate_segments,
)
from corpus import FIXTURES

CORPUS = Path(__file__).resolve().parents[1] / "corpus"


def _manifest(feature, sid):
    return json.loads((CORPUS / feature / sid / "manifest.json").read_text(encoding="utf-8"))


def test_four_adapters_registered():
    assert set(ADAPTERS.keys()) == {"subtitle", "comic", "web", "pdf"}
    assert isinstance(ADAPTERS["subtitle"], SubtitleAdapter)
    assert isinstance(ADAPTERS["comic"], ComicAdapter)
    assert isinstance(ADAPTERS["web"], WebAdapter)
    assert isinstance(ADAPTERS["pdf"], PdfAdapter)


def test_input_fingerprint_deterministic_and_sensitive():
    kwargs = dict(
        source_text="こんにちは",
        source_revision="1",
        source_lang="ja",
        target_lang="zh-Hans",
        context_texts=["前", "後"],
        context_source_revisions=["1", "1"],
        glossary_fingerprint="0" * 64,
        prompt_template_version="1",
    )
    a = input_fingerprint(**kwargs)
    b = input_fingerprint(**kwargs)
    assert a == b
    assert len(a) == 64
    changed = input_fingerprint(**{**kwargs, "source_text": "こんばんは"})
    assert changed != a


def test_execution_fingerprint_records_provider_and_quality():
    a = execution_fingerprint(
        provider_profile_id="deepseek",
        provider_profile_revision="0",
        model_manifest_hash="unavailable",
        model_file_hashes=[],
        runtime_version="v1",
        template_hash="unavailable",
        effective_parameters={"temperature": 0.0},
        quality="standard",
    )
    b = execution_fingerprint(
        provider_profile_id="local",
        provider_profile_revision="0",
        model_manifest_hash="unavailable",
        model_file_hashes=[],
        runtime_version="v1",
        template_hash="unavailable",
        effective_parameters={"temperature": 0.0},
        quality="standard",
    )
    assert a != b


def test_subtitle_prepare_human_subtitle_routes_without_asr():
    manifest = _manifest("subtitle", "sub-01")
    prepared = ADAPTERS["subtitle"].prepare(manifest, Path("/tmp"))
    assert prepared["mode"] == "subtitle"
    assert prepared["subtitle_path"].name == "dialogue.srt"


def test_subtitle_prepare_asr_sample_never_exposes_subtitle_file():
    manifest = _manifest("subtitle", "sub-15")
    # sub-15 is an ASR sample whose human recording is a declared corpus gap;
    # the adapter must classify it as a missing-test execution failure, not
    # expose a subtitle file or silently pass.
    with pytest.raises(EExecutionError):
        ADAPTERS["subtitle"].prepare(manifest, Path("/tmp"))


def test_asr_sample_with_subtitle_input_is_e_input(tmp_path):
    manifest = _manifest("subtitle", "sub-15")
    manifest["inputs"] = [{"role": "subtitles", "path": "input/dialogue.srt"}]
    with pytest.raises(EInputError):
        ADAPTERS["subtitle"].prepare(manifest, Path("/tmp"))


def test_local_translation_without_model_is_e_execution(tmp_path):
    segments = [{"segment_id": "s1", "source_text": "こんにちは"}]
    candidate = {
        "provider_profile_snapshot": {"provider": "local", "local": True},
        "sampling": {"temperature": 0.0, "max_tokens": 64},
        "engine_versions": {"llm": "unavailable"},
        "model_files": [],
        "chat_template_sha256": "unavailable",
        "glossary_sha256": "0" * 64,
        "source_revision": "1",
    }
    with pytest.raises(EExecutionError):
        translate_segments(
            segments,
            source_lang="ja",
            target_lang="zh-Hans",
            quality="standard",
            candidate=candidate,
            glossary_terms=[],
            prompt_template_version="1",
            glossary_fingerprint="0" * 64,
        )


def test_cloud_standin_requires_key(monkeypatch):
    monkeypatch.delenv("TOKENHUB_API_KEY", raising=False)
    segments = [{"segment_id": "s1", "source_text": "こんにちは"}]
    candidate = {
        "provider_profile_snapshot": {
            "provider": "deepseek",
            "local": False,
            "test_override": True,
        },
        "sampling": {"temperature": 0.0, "max_tokens": 64},
        "engine_versions": {"llm": "deepseek-v4-flash"},
        "model_files": [],
        "chat_template_sha256": "unavailable",
        "glossary_sha256": "0" * 64,
        "source_revision": "1",
    }
    with pytest.raises(EExecutionError) as info:
        translate_segments(
            segments,
            source_lang="ja",
            target_lang="zh-Hans",
            quality="standard",
            candidate=candidate,
            glossary_terms=[],
            prompt_template_version="1",
            glossary_fingerprint="0" * 64,
        )
    assert "TOKENHUB_API_KEY" in str(info.value)


def test_corpus_validates_clean_in_worktree():
    errors, _gaps, manifests = FIXTURES.validate_corpus(CORPUS)
    assert errors == []


# --------------------------------------------------------------------------
# Export stages actually execute (finding 2)
# --------------------------------------------------------------------------

def _candidate():
    return {
        "provider_profile_snapshot": {"provider": "local", "local": True},
        "sampling": {"temperature": 0.0, "max_tokens": 64},
        "engine_versions": {"llm": "unavailable"},
        "model_files": [],
        "chat_template_sha256": "unavailable",
        "glossary_sha256": "0" * 64,
        "source_revision": "1",
    }


def _fake_translations(segments, **kwargs):
    return [
        {
            "segment_id": s["segment_id"],
            "text": "译文",
            "quality": kwargs["quality"],
            "source_language": kwargs["source_lang"],
            "target_language": kwargs["target_lang"],
            "input_fingerprint": "x" * 64,
            "execution_fingerprint": "y" * 64,
            "provider": "local",
            "local": True,
            "test_override": False,
        }
        for s in segments
    ]


def test_pdf_execute_runs_typeset_and_export(monkeypatch, tmp_path):
    from adapters.pdf import PdfAdapter

    monkeypatch.setattr("adapters.pdf.translate_segments", _fake_translations)
    manifest = _manifest("pdf", "pdf-01")
    adapter = PdfAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    execution = adapter.execute(prepared, _candidate(), "standard", "end_to_end", tmp_path)
    assert execution["routes"] == ["render", "extract", "translate", "typeset", "export"]
    actual = adapter.project(execution, tmp_path)
    assert actual["regions"], "PDF adapter must project placement regions"
    assert any(a["media_type"] == "application/pdf" for a in actual["artifacts"])


def test_comic_execute_runs_repair_typeset_export(monkeypatch, tmp_path):
    from adapters.comic import ComicAdapter
    from transly_engine.ocr.types import OcrBlock

    class _Result:
        pass

    result = _Result()
    result.blocks = [
        OcrBlock(
            source_text="おはよう。",
            polygon=((0.1, 0.1), (0.4, 0.1), (0.4, 0.2), (0.1, 0.2)),
            bbox=(0.1, 0.1, 0.4, 0.2),
            writing_mode="horizontal_ltr",
            confidence=0.95,
            locator="com-01-b01",
            ordinal=0,
        ),
        OcrBlock(
            source_text="早いね。",
            polygon=((0.5, 0.1), (0.8, 0.1), (0.8, 0.2), (0.5, 0.2)),
            bbox=(0.5, 0.1, 0.8, 0.2),
            writing_mode="horizontal_ltr",
            confidence=0.95,
            locator="com-01-b02",
            ordinal=1,
        ),
    ]
    monkeypatch.setattr("adapters.comic.run_ocr", lambda *a, **k: result)
    monkeypatch.setattr("adapters.comic.translate_segments", _fake_translations)

    import numpy as np

    from transly_engine.image import run_repair_image as _real_repair

    def _repair_with_inpainter(page, **kwargs):
        # A synthetic inpainter stands in for the absent LaMa weights, exactly as
        # the engine's own image tests do; the repair/typeset/export stages still
        # run for real.
        return _real_repair(
            page, inpainter=lambda im, m: np.where(m[..., None], 128, im), **kwargs
        )

    monkeypatch.setattr("adapters.comic.run_repair_image", _repair_with_inpainter)
    manifest = _manifest("comic", "com-01")
    adapter = ComicAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    execution = adapter.execute(prepared, _candidate(), "standard", "end_to_end", tmp_path)
    assert execution["routes"] == ["ocr", "translate", "repair", "typeset", "export"]
    assert execution["artifacts"], "comic adapter must write the exported image"
    assert execution["regions"], "comic adapter must project repair regions"
    assert any(a["sha256"] and len(a["sha256"]) == 64 for a in execution["artifacts"])


def test_subtitle_export_artifacts_carry_sha256(monkeypatch, tmp_path):
    from adapters.subtitle import SubtitleAdapter

    monkeypatch.setattr("adapters.subtitle.translate_segments", _fake_translations)
    manifest = _manifest("subtitle", "sub-01")
    adapter = SubtitleAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    execution = adapter.execute(prepared, _candidate(), "standard", "end_to_end", tmp_path)
    actual = adapter.project(execution, tmp_path)
    assert actual["artifacts"]
    assert all(a["sha256"] and len(a["sha256"]) == 64 for a in actual["artifacts"])


# --------------------------------------------------------------------------
# eval-host unavailable status (fix round finding 4)
# --------------------------------------------------------------------------

def _local_candidate():
    return {
        "provider_profile_snapshot": {"provider": "local", "local": True},
        "sampling": {"temperature": 0.0, "max_tokens": 64},
        "engine_versions": {"llm": "unavailable"},
        "model_files": [],
        "chat_template_sha256": "unavailable",
        "glossary_sha256": "0" * 64,
        "source_revision": "1",
    }


class _Completed:
    def __init__(self, stdout, returncode=0, stderr=""):
        self.stdout = stdout
        self.returncode = returncode
        self.stderr = stderr


def test_local_translation_unavailable_status_is_e_execution(monkeypatch):
    # The eval-host may exit 0 with {"text": null, "status": "unavailable"} when
    # TRANSLY_MODEL_ASSETS points at a manifest but no runtime is wired. That
    # must never count as a completed sample; it is E_EXECUTION.
    monkeypatch.setattr(
        "adapters.base.subprocess.run",
        lambda *a, **k: _Completed(
            json.dumps(
                {"text": None, "status": "unavailable", "provider": "local",
                 "local": True, "reason": "local translation runtime not wired"}
            )
        ),
    )
    segments = [{"segment_id": "s1", "source_text": "こんにちは"}]
    with pytest.raises(EExecutionError) as info:
        translate_segments(
            segments,
            source_lang="ja",
            target_lang="zh-Hans",
            quality="standard",
            candidate=_local_candidate(),
            glossary_terms=[],
            prompt_template_version="1",
            glossary_fingerprint="0" * 64,
        )
    assert "not wired" in str(info.value) or "unavailable" in str(info.value)


# --------------------------------------------------------------------------
# Diagnostic variants consume injected gold (fix round 3, finding 2)
# --------------------------------------------------------------------------

def test_subtitle_execute_consumes_injected_gold(monkeypatch, tmp_path):
    from adapters.subtitle import SubtitleAdapter

    monkeypatch.setattr("adapters.subtitle.translate_segments", _fake_translations)
    manifest = _manifest("subtitle", "sub-01")
    adapter = SubtitleAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    prepared["injected_segments"] = [
        {"segment_id": "sub-01-s01", "source_text": "おはよう", "gold_source": "source_text"},
    ]
    execution = adapter.execute(prepared, _candidate(), "standard", "gold_text", tmp_path)
    assert execution["routes"] == ["gold_text", "translate"]
    assert execution["segments"][0]["segment_id"] == "sub-01-s01"
    assert execution["segments"][0]["source_text"] == "おはよう"


def test_subtitle_project_injected_variant_no_reflow(monkeypatch, tmp_path):
    from adapters.subtitle import SubtitleAdapter

    monkeypatch.setattr("adapters.subtitle.translate_segments", _fake_translations)
    manifest = _manifest("subtitle", "sub-01")
    adapter = SubtitleAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    prepared["injected_segments"] = [
        {"segment_id": "sub-01-s01", "source_text": "おはよう", "gold_source": "source_text"},
    ]
    execution = adapter.execute(prepared, _candidate(), "standard", "gold_text", tmp_path)
    actual = adapter.project(execution, tmp_path)
    assert actual["subtitle_cues"] == []
    assert actual["artifacts"] == []


def test_web_execute_consumes_injected_gold(monkeypatch, tmp_path):
    from adapters.web import WebAdapter

    monkeypatch.setattr("adapters.web.translate_segments", _fake_translations)
    manifest = _manifest("web", "web-01")
    adapter = WebAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    prepared["injected_segments"] = [
        {"segment_id": "web-01-s01", "source_text": "見出し", "gold_source": "source_text"},
    ]
    execution = adapter.execute(prepared, _candidate(), "standard", "gold_text", tmp_path)
    assert execution["routes"] == ["gold_text", "translate"]
    assert execution["units"] == []
    assert execution["segments"][0]["segment_id"] == "web-01-s01"


def test_web_project_injected_variant_no_export(monkeypatch, tmp_path):
    from adapters.web import WebAdapter

    monkeypatch.setattr("adapters.web.translate_segments", _fake_translations)
    manifest = _manifest("web", "web-01")
    adapter = WebAdapter()
    prepared = adapter.prepare(manifest, tmp_path)
    prepared["injected_segments"] = [
        {"segment_id": "web-01-s01", "source_text": "見出し", "gold_source": "source_text"},
    ]
    execution = adapter.execute(prepared, _candidate(), "standard", "gold_text", tmp_path)
    actual = adapter.project(execution, tmp_path)
    assert actual["web_units"] == []
    assert actual["artifacts"] == []
