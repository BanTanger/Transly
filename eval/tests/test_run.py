"""Run / finalize / baseline orchestration and exit-code matrix (T27)."""

import importlib.util
import json
import re
import signal
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
EVAL = REPO / "eval"
POLICY = EVAL / "policy" / "v1.json"


def _load_run():
    spec = importlib.util.spec_from_file_location("eval_run", EVAL / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


run_mod = _load_run()


def _sha(data: bytes) -> str:
    return run_mod._sha256_bytes(data)


def _request(overrides=None):
    request = {
        "version": 1,
        "run_id": "t1",
        "purpose": "diagnostic",
        "suite": "core",
        "features": ["subtitle"],
        "qualities": ["standard"],
        "policy": {"path": "eval/policy/v1.json"},
        "candidate": {
            "provider_profile_snapshot": {"provider": "local", "local": True},
            "sampling": {"temperature": 0.0, "max_tokens": 64},
            "engine_versions": {"llm": "unavailable"},
            "model_files": [],
            "chat_template_sha256": "unavailable",
            "glossary_sha256": "0" * 64,
            "source_revision": "1",
        },
        "runtime": {"network": "none", "gpu_concurrency": 1, "sample_timeout_seconds": 1800},
        "samples": ["sub-01"],
    }
    if overrides:
        request.update(overrides)
    return request


def _write_request(tmp_path, request=None):
    request = request or _request()
    path = tmp_path / "request.json"
    path.write_text(json.dumps(request, ensure_ascii=False), encoding="utf-8")
    return path


@pytest.fixture
def runs_root(tmp_path, monkeypatch):
    root = tmp_path / "eval-runs"
    monkeypatch.setattr(run_mod, "RUNS_ROOT", root)
    monkeypatch.setattr(run_mod, "BASELINES_ROOT", tmp_path / "baselines")
    return root


# --------------------------------------------------------------------------
# Request validation
# --------------------------------------------------------------------------


def test_network_must_be_closed_enum():
    errors = run_mod.validate_request(_request({"runtime": {"network": "banana"}}))
    assert any("network" in e for e in errors)


def test_network_allow_requires_cloud_standin():
    request = _request(
        {
            "runtime": {"network": "allow"},
            "candidate": {"provider_profile_snapshot": {"provider": "local", "local": True}},
        }
    )
    errors = run_mod.validate_request(request)
    assert any("cloud stand-in" in e for e in errors)


def test_network_none_rejects_cloud_standin():
    request = _request(
        {
            "runtime": {"network": "none"},
            "candidate": {
                "provider_profile_snapshot": {
                    "provider": "deepseek",
                    "local": False,
                    "test_override": True,
                }
            },
        }
    )
    errors = run_mod.validate_request(request)
    assert any("offline" in e for e in errors)


def test_release_rejects_samples_filter_and_single_quality():
    request = _request(
        {
            "purpose": "release",
            "features": ["subtitle", "comic", "web", "pdf"],
            "qualities": ["standard"],
            "baseline_id": "accepted-001",
        }
    )
    errors = run_mod.validate_request(request)
    assert any("quality" in e for e in errors)

    request = _request(
        {
            "purpose": "release",
            "features": ["subtitle", "comic", "web", "pdf"],
            "qualities": ["fast", "standard", "refined"],
            "baseline_id": "accepted-001",
            "samples": ["sub-01"],
        }
    )
    errors = run_mod.validate_request(request)
    assert any("samples filter" in e for e in errors)


# --------------------------------------------------------------------------
# Sample filter and baseline id
# --------------------------------------------------------------------------


def test_unknown_sample_filter_returns_execution(runs_root, tmp_path):
    path = _write_request(tmp_path, _request({"samples": ["no-such-sample"]}))
    assert run_mod.run(path) == run_mod.EXIT_EXECUTION


def test_bogus_baseline_id_returns_mismatch(runs_root, tmp_path):
    request = _request(
        {
            "purpose": "release",
            "run_id": "rel-bogus",
            "features": ["subtitle", "comic", "web", "pdf"],
            "qualities": ["fast", "standard", "refined"],
            "baseline_id": "no-such-baseline",
            "samples": [],
        }
    )
    path = _write_request(tmp_path, request)
    assert run_mod.run(path) == run_mod.EXIT_BASELINE_MISMATCH


def test_cancel_flag_returns_130(runs_root, tmp_path, monkeypatch):
    monkeypatch.setattr(run_mod, "_CANCELLED", True)
    path = _write_request(tmp_path)
    assert run_mod.run(path) == run_mod.EXIT_CANCELLED


# --------------------------------------------------------------------------
# Offline guard
# --------------------------------------------------------------------------


def test_offline_guard_blocks_socket(tmp_path):
    from adapters.base import block_network, unblock_network

    block_network()
    try:
        import socket

        with pytest.raises(Exception):
            socket.create_connection(("127.0.0.1", 1), timeout=0.1)
    finally:
        unblock_network()


def test_offline_guard_urllib_socket_attempt_raises_offline_error(tmp_path):
    # The DeepSeek stand-in POSTs through urllib; under the guard any such
    # socket attempt must surface as the classified offline EExecutionError,
    # never as a TypeError from a replaced socket.socket.
    from adapters.base import EExecutionError, block_network, unblock_network

    block_network()
    try:
        import urllib.request

        with pytest.raises(EExecutionError) as info:
            urllib.request.urlopen("http://127.0.0.1:1", timeout=0.5)
        assert "network access blocked" in str(info.value)
    finally:
        unblock_network()


def test_offline_guard_keeps_socket_class_and_trafilatura_imports():
    # Trafilatura 2.4.0 evaluates `socket.socket | int` in a module-level
    # annotation at import, so the guard must keep socket.socket a class and
    # block the connection methods instead. Force a fresh Trafilatura import so
    # the annotation is re-evaluated under the guard, then run the real offline
    # web extraction path.
    from adapters.base import block_network, unblock_network

    for name in list(sys.modules):
        if name == "trafilatura" or name.startswith("trafilatura."):
            del sys.modules[name]

    block_network()
    try:
        import socket

        assert isinstance(socket.socket, type)  # not replaced by a function

        import trafilatura  # noqa: F401

        from transly_engine.web.errors import BrowserNotFoundError
        from transly_engine.web.pipeline import FetchedPage, run_extract_web

        html = (EVAL / "corpus" / "web" / "web-01" / "input" / "page.html").read_text(
            encoding="utf-8"
        )

        def fetch_html(url):
            return FetchedPage(url=url, html=html)

        def render(url):
            raise BrowserNotFoundError("no offline renderer")

        document = run_extract_web(
            "urn:transly:corpus:web-01", fetch_html=fetch_html, render=render
        )
        assert document.units
    finally:
        unblock_network()


# --------------------------------------------------------------------------
# Signal handling end-to-end
# --------------------------------------------------------------------------


def test_sigint_returns_130(tmp_path):
    # A real SIGINT must map to the 130 exit code through the installed handler.
    harness = tmp_path / "sigint_harness.py"
    harness.write_text(
        "import sys, time\n"
        "sys.path.insert(0, sys.argv[1])\n"
        "sys.path.insert(0, sys.argv[2])\n"
        "import run as eval_run\n"
        "eval_run._install_signal_handlers()\n"
        "print('ready', flush=True)\n"
        "while not eval_run._CANCELLED:\n"
        "    time.sleep(0.01)\n"
        "sys.exit(eval_run.EXIT_CANCELLED)\n",
        encoding="utf-8",
    )
    proc = subprocess.Popen(
        [
            sys.executable,
            str(harness),
            str(EVAL),
            str(REPO / "engine"),
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdout.readline().strip() == "ready"
    proc.send_signal(signal.SIGINT)
    try:
        code = proc.wait(timeout=30)
    except subprocess.TimeoutExpired:
        proc.kill()
        raise AssertionError("harness did not exit after SIGINT")
    assert code == 130


# --------------------------------------------------------------------------
# Finalize
# --------------------------------------------------------------------------


def _write_run_dir(runs_root, run_id, samples, status="complete", gate="review_required"):
    run_dir = runs_root / run_id
    (run_dir / "samples").mkdir(parents=True)
    request = _request({"run_id": run_id})
    (run_dir / "request.json").write_text(json.dumps(request), encoding="utf-8")
    report = {
        "schema_version": 1,
        "run_id": run_id,
        "status": status,
        "gate": gate,
        "samples": samples,
    }
    (run_dir / "report.json").write_text(json.dumps(report), encoding="utf-8")
    return run_dir, request


def _complete_sample(actual_sha256=None):
    sample = {
        "feature": "subtitle",
        "sample_id": "sub-01",
        "quality": "standard",
        "language": "ja",
        "tags": ["human_subtitles"],
        "required_metrics": ["rubric", "proper_noun", "chrf"],
        "status": "complete",
        "actual_sha256": actual_sha256,
        "routes": [],
        "metrics": {
            "rubric": {
                "metric": "rubric",
                "value": None,
                "missing_human": True,
                "missing_axes": ["adequacy", "fluency", "terminology"],
                "critical": 0,
                "record_count": 0,
            },
            "proper_noun": {"metric": "proper_noun", "value": None, "not_applicable": True},
            "chrf": {"metric": "chrf", "value": 100.0},
        },
    }
    return sample


def test_finalize_incomplete_run_returns_3(runs_root, tmp_path):
    run_dir, _request = _write_run_dir(
        runs_root, "fin-incomplete", [_complete_sample()], status="incomplete"
    )
    human = tmp_path / "human.jsonl"
    human.write_text("", encoding="utf-8")
    assert run_mod.finalize(run_dir, human) == run_mod.EXIT_EXECUTION


def test_finalize_empty_human_returns_4(runs_root, tmp_path):
    run_dir, _req = _write_run_dir(runs_root, "fin-empty", [_complete_sample()])
    human = tmp_path / "human.jsonl"
    human.write_text("", encoding="utf-8")
    assert run_mod.finalize(run_dir, human) == run_mod.EXIT_REVIEW_REQUIRED


def test_finalize_model_judge_returns_2(runs_root, tmp_path):
    run_dir, _req = _write_run_dir(runs_root, "fin-judge", [_complete_sample()])
    human = tmp_path / "human.jsonl"
    record = {
        "run_id": "fin-judge",
        "feature": "subtitle",
        "sample_id": "sub-01",
        "quality": "standard",
        "actual_sha256": "0" * 64,
        "reviewer": "gpt-4 judge",
        "reviewed_at": "2026-12-06",
        "adequacy": 5,
        "fluency": 5,
        "terminology": 5,
        "defects": [],
    }
    human.write_text(json.dumps(record) + "\n", encoding="utf-8")
    assert run_mod.finalize(run_dir, human) == run_mod.EXIT_INPUT


def test_finalize_tampered_sha_returns_4(runs_root, tmp_path):
    # The human record's actual_sha256 no longer matches the re-hashed
    # actual.json, so no rubric binds and the gate stays review_required.
    sample = _complete_sample(actual_sha256="0" * 64)
    run_dir, _req = _write_run_dir(runs_root, "fin-tamper", [sample])
    sample_dir = run_dir / "samples" / "subtitle" / "sub-01" / "standard"
    sample_dir.mkdir(parents=True)
    (sample_dir / "actual.json").write_text('{"segments": []}', encoding="utf-8")
    human = tmp_path / "human.jsonl"
    record = {
        "run_id": "fin-tamper",
        "feature": "subtitle",
        "sample_id": "sub-01",
        "quality": "standard",
        "actual_sha256": "a" * 64,
        "reviewer": "A. Reviewer",
        "reviewed_at": "2026-12-06",
        "adequacy": 5,
        "fluency": 5,
        "terminology": 5,
        "defects": [],
    }
    human.write_text(json.dumps(record) + "\n", encoding="utf-8")
    assert run_mod.finalize(run_dir, human) == run_mod.EXIT_REVIEW_REQUIRED


# --------------------------------------------------------------------------
# Baseline
# --------------------------------------------------------------------------


def test_baseline_non_pass_returns_5(runs_root, tmp_path):
    run_dir, _req = _write_run_dir(
        runs_root, "base-nonpass", [_complete_sample()], gate="fail"
    )
    assert run_mod.baseline(run_dir, "b1") == run_mod.EXIT_BASELINE_MISMATCH


# --------------------------------------------------------------------------
# Fix round: policy tamper, eval-host unavailable, gold variants, baseline口径, docs
# --------------------------------------------------------------------------

def test_policy_tamper_returns_input_2(tmp_path, runs_root, capsys):
    tampered = tmp_path / "policy-tampered.json"
    data = json.loads(POLICY.read_text(encoding="utf-8"))
    data["gates"]["Q03"]["absolute"]["compliance_overall"] = 0.5
    tampered.write_text(json.dumps(data), encoding="utf-8")
    request = _request({"policy": {"path": str(tampered)}})
    path = _write_request(tmp_path, request)
    with pytest.raises(SystemExit) as info:
        run_mod.run(path)
    assert info.value.code == run_mod.EXIT_INPUT
    out = capsys.readouterr().out
    assert "policy invalid" in out
    assert "Traceback" not in out


def test_missing_policy_file_returns_input_2(tmp_path, runs_root, capsys):
    request = _request({"policy": {"path": str(tmp_path / "no-such-policy.json")}})
    path = _write_request(tmp_path, request)
    with pytest.raises(SystemExit) as info:
        run_mod.run(path)
    assert info.value.code == run_mod.EXIT_INPUT
    assert "policy invalid" in capsys.readouterr().out


def test_gold_translation_injects_reference_not_source(tmp_path):
    manifest = json.loads(
        (EVAL / "corpus" / "subtitle" / "sub-01" / "manifest.json").read_text(encoding="utf-8")
    )
    golden = json.loads(
        (EVAL / "corpus" / "subtitle" / "sub-01" / "golden" / "content.json").read_text(encoding="utf-8")
    )
    work_dir = tmp_path / "work"
    gold_text = run_mod._inject_gold(manifest, "gold_text", work_dir)
    gold_translation = run_mod._inject_gold(manifest, "gold_translation", work_dir)
    assert gold_text[0]["gold_source"] == "source_text"
    assert gold_translation[0]["gold_source"] == "translation"
    assert gold_text[0]["source_text"] == golden["segments"][0]["source_text"]
    assert gold_translation[0]["source_text"] == golden["segments"][0]["translations"][0]
    assert gold_text[0]["source_text"] != gold_translation[0]["source_text"]


def _write_baseline(tmp_path, baseline_id, *, metric_versions, backend="metal"):
    baseline_dir = tmp_path / "baselines" / baseline_id
    baseline_dir.mkdir(parents=True)
    policy = run_mod.load_policy(POLICY)
    report = {
        "policy_sha256": policy["_sha256"],
        "corpus_sha256": run_mod.FIXTURES.corpus_fingerprint(run_mod.CORPUS_ROOT),
        "metric_versions": metric_versions,
        "platform": {"os": "macos", "arch": "arm64", "backend": backend},
    }
    (baseline_dir / "report.json").write_text(json.dumps(report), encoding="utf-8")
    return policy


def _release_request(**overrides):
    return _request(
        {
            "purpose": "release",
            "features": ["subtitle", "comic", "web", "pdf"],
            "qualities": ["fast", "standard", "refined"],
            "samples": [],
            **overrides,
        }
    )


def test_baseline_incompatible_metric_versions_returns_5(runs_root, tmp_path):
    policy = _write_baseline(
        tmp_path, "metric-mismatch",
        metric_versions={"comet": "v-old"},
    )
    request = _release_request(
        baseline_id="metric-mismatch",
        metric_versions={"comet": "v-new"},
    )
    assert run_mod._load_baseline_for(request, policy) == run_mod.EXIT_BASELINE_MISMATCH


def test_baseline_incompatible_backend_returns_5(runs_root, tmp_path):
    policy = _write_baseline(
        tmp_path, "backend-mismatch",
        metric_versions={},
        backend="cuda",
    )
    request = _release_request(baseline_id="backend-mismatch")
    assert run_mod._load_baseline_for(request, policy) == run_mod.EXIT_BASELINE_MISMATCH


def test_baseline_compatible_metric_versions_and_backend_accepted(runs_root, tmp_path):
    policy = _write_baseline(
        tmp_path, "metric-ok",
        metric_versions={},
        backend="metal",
    )
    request = _release_request(baseline_id="metric-ok")
    result = run_mod._load_baseline_for(request, policy)
    assert isinstance(result, dict)


def test_design_doc_network_enum_matches_implementation():
    doc = (REPO / "docs" / "design" / "17-eval.md").read_text(encoding="utf-8")
    match = re.search(r'runtime:\s*\{network:\s*"([^"]+)"', doc)
    assert match is not None
    assert match.group(1) in run_mod.NETWORK_MODES


# --------------------------------------------------------------------------
# Fix round 3: finalize re-binds every time (finding 1) and variant validation
# (finding 2)
# --------------------------------------------------------------------------

def _human_record(run_id, actual_sha256, reviewer="A. Reviewer"):
    return {
        "run_id": run_id,
        "feature": "subtitle",
        "sample_id": "sub-01",
        "quality": "standard",
        "actual_sha256": actual_sha256,
        "reviewer": reviewer,
        "reviewed_at": "2026-12-06",
        "adequacy": 5,
        "fluency": 5,
        "terminology": 5,
        "defects": [],
    }


def _write_finalizable_run(runs_root, run_id):
    run_dir, _req = _write_run_dir(runs_root, run_id, [_complete_sample()])
    sample_dir = run_dir / "samples" / "subtitle" / "sub-01" / "standard"
    sample_dir.mkdir(parents=True)
    (sample_dir / "actual.json").write_text('{"segments": []}', encoding="utf-8")
    authoritative = _sha(b'{"segments": []}')
    return run_dir, authoritative


def test_finalize_rerun_empty_human_clears_rubric_returns_4(runs_root, tmp_path):
    run_dir, authoritative = _write_finalizable_run(runs_root, "fin-rerun-empty")
    valid = tmp_path / "valid.jsonl"
    valid.write_text(
        json.dumps(_human_record("fin-rerun-empty", authoritative)) + "\n",
        encoding="utf-8",
    )
    assert run_mod.finalize(run_dir, valid) == run_mod.EXIT_OK
    empty = tmp_path / "empty.jsonl"
    empty.write_text("", encoding="utf-8")
    assert run_mod.finalize(run_dir, empty) == run_mod.EXIT_REVIEW_REQUIRED
    report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    assert report["gate"] == "review_required"
    assert report["samples"][0]["metrics"]["rubric"]["missing_human"] is True


def test_finalize_rerun_stale_hash_clears_rubric_returns_4(runs_root, tmp_path):
    run_dir, authoritative = _write_finalizable_run(runs_root, "fin-rerun-stale")
    valid = tmp_path / "valid.jsonl"
    valid.write_text(
        json.dumps(_human_record("fin-rerun-stale", authoritative)) + "\n",
        encoding="utf-8",
    )
    assert run_mod.finalize(run_dir, valid) == run_mod.EXIT_OK
    stale = tmp_path / "stale.jsonl"
    stale.write_text(
        json.dumps(_human_record("fin-rerun-stale", "a" * 64)) + "\n",
        encoding="utf-8",
    )
    assert run_mod.finalize(run_dir, stale) == run_mod.EXIT_REVIEW_REQUIRED
    report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    assert report["gate"] == "review_required"
    assert report["samples"][0]["metrics"]["rubric"]["missing_human"] is True


def test_finalize_persists_human_and_baseline_copies_it(runs_root, tmp_path):
    run_dir, authoritative = _write_finalizable_run(runs_root, "fin-persist")
    record = _human_record("fin-persist", authoritative)
    human = tmp_path / "human.jsonl"
    human.write_text(json.dumps(record) + "\n", encoding="utf-8")
    assert run_mod.finalize(run_dir, human) == run_mod.EXIT_OK

    persisted = run_dir / "human.jsonl"
    assert persisted.is_file()
    parsed = [
        json.loads(line)
        for line in persisted.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    assert parsed == [record]

    report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    assert report["human"]["records"] == 1
    assert report["human"]["sha256"] == run_mod._sha256_bytes(persisted.read_bytes())

    assert run_mod.baseline(run_dir, "b1") == run_mod.EXIT_OK
    baseline_human = run_mod.BASELINES_ROOT / "b1" / "human.jsonl"
    assert baseline_human.is_file()
    baseline_parsed = [
        json.loads(line)
        for line in baseline_human.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    assert baseline_parsed == [record]


def test_unknown_variant_rejected():
    errors = run_mod.validate_request(_request({"variants": ["bogus"]}))
    assert any("unknown variants" in e for e in errors)


def test_release_rejects_diagnostic_variants():
    request = _request(
        {
            "purpose": "release",
            "features": ["subtitle", "comic", "web", "pdf"],
            "qualities": ["fast", "standard", "refined"],
            "samples": [],
            "variants": ["end_to_end", "gold_text"],
        }
    )
    errors = run_mod.validate_request(request)
    assert any("diagnostic variants" in e for e in errors)
