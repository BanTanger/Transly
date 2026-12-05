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
