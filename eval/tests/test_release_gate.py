"""Release-gate refusal matrix and the complete-fixture pass path (T30).

The gate cross-checks the frozen manifest, the package bytes, the eval run
report/baseline, the T28 desktop evidence and the controlled fingerprints. These
tests pin each refusal class and one full pass so a release list is only ever
printed when every item matches.
"""

import hashlib
import importlib.util
import json
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]


def _load_gate():
    spec = importlib.util.spec_from_file_location(
        "release_gate", REPO / "scripts" / "release-gate.py"
    )
    module = importlib.util.module_from_spec(spec)
    import sys

    sys.modules["release_gate"] = module
    spec.loader.exec_module(module)
    return module


gate_mod = _load_gate()

F_CORPUS = "a" * 64
F_POLICY = "b" * 64
F_TREE = "c" * 64
F_PROMPT = "d" * 64
F_TEMPLATE = "e" * 64
F_MODEL = "f" * 64


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _pin_fingerprints(monkeypatch, *, corpus=F_CORPUS, policy=F_POLICY, tree=F_TREE,
                      prompt=F_PROMPT, template=F_TEMPLATE):
    monkeypatch.setattr(gate_mod, "corpus_fingerprint", lambda root: corpus)
    monkeypatch.setattr(gate_mod, "policy_fingerprint", lambda root: policy)
    monkeypatch.setattr(gate_mod, "working_tree_fingerprint", lambda root: tree)
    monkeypatch.setattr(
        gate_mod, "controlled_fingerprint",
        lambda root, name: {"prompt": prompt, "template": template}[name],
    )
    monkeypatch.setattr(gate_mod, "check_corpus_gaps", lambda root: [])


# --------------------------------------------------------------------------
# Controlled fingerprints
# --------------------------------------------------------------------------

def test_fingerprint_files_changes_on_content_change(tmp_path):
    path = tmp_path / "f.txt"
    path.write_text("one", encoding="utf-8")
    before = gate_mod._fingerprint_files(tmp_path, ["f.txt"])
    path.write_text("two", encoding="utf-8")
    after = gate_mod._fingerprint_files(tmp_path, ["f.txt"])
    assert before != after


def test_fingerprint_files_changes_on_rename(tmp_path):
    (tmp_path / "a.txt").write_text("same", encoding="utf-8")
    before = gate_mod._fingerprint_files(tmp_path, ["a.txt"])
    (tmp_path / "a.txt").rename(tmp_path / "b.txt")
    after = gate_mod._fingerprint_files(tmp_path, ["b.txt"])
    assert before != after


def test_check_fingerprints_passes_when_all_match(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": F_CORPUS, "policy_sha256": F_POLICY}
    request = {
        "candidate": {
            "working_tree_sha256": F_TREE,
            "model_files": [{"path": "w.bin", "sha256": _sha(b"weights")}],
            "prompt_sha256": F_PROMPT,
            "chat_template_sha256": F_TEMPLATE,
        }
    }
    (tmp_path / "w.bin").write_bytes(b"weights")
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert refusals == []


def test_check_fingerprints_refuses_corpus_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": "0" * 64, "policy_sha256": F_POLICY}
    request = {"candidate": {"working_tree_sha256": F_TREE}}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "corpus"
               for r in refusals)


def test_check_fingerprints_refuses_policy_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": F_CORPUS, "policy_sha256": "0" * 64}
    request = {"candidate": {"working_tree_sha256": F_TREE}}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "policy"
               for r in refusals)


def test_check_fingerprints_refuses_missing_weights(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": F_CORPUS, "policy_sha256": F_POLICY}
    request = {"candidate": {"working_tree_sha256": F_TREE, "model_files": []}}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "model_weights_missing" for r in refusals)


def test_check_fingerprints_refuses_unpinned_prompt_template(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": F_CORPUS, "policy_sha256": F_POLICY}
    request = {
        "candidate": {
            "working_tree_sha256": F_TREE,
            "model_files": [{"path": "w.bin", "sha256": _sha(b"w")}],
            "prompt_sha256": "unavailable",
            "chat_template_sha256": None,
        }
    }
    (tmp_path / "w.bin").write_bytes(b"w")
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "missing_item" and r["item"] == "prompt" for r in refusals)
    assert any(r["category"] == "missing_item" and r["item"] == "template" for r in refusals)


# --------------------------------------------------------------------------
# Eval run refusal classes
# --------------------------------------------------------------------------

def _release_report(overrides=None):
    report = {
        "suite": "full",
        "status": "complete",
        "gate": "pass",
        "exit_code": 0,
        "platform": {"backend": "metal"},
    }
    if overrides:
        report.update(overrides)
    return report


def _release_request(overrides=None):
    request = {
        "purpose": "release",
        "features": ["subtitle", "comic", "web", "pdf"],
        "qualities": ["fast", "standard", "refined"],
        "variants": ["end_to_end"],
        "baseline_id": "b1",
    }
    if overrides:
        request.update(overrides)
    return request


def test_check_eval_run_passes_release_shape():
    refusals = gate_mod.check_eval_run(_release_report(), _release_request())
    assert refusals == []


def test_check_eval_run_refuses_core_only():
    refusals = gate_mod.check_eval_run(
        _release_report({"suite": "core"}), _release_request()
    )
    assert any(r["category"] == "core_only" for r in refusals)


def test_check_eval_run_refuses_diagnostic_purpose():
    refusals = gate_mod.check_eval_run(
        _release_report(), _release_request({"purpose": "diagnostic"})
    )
    assert any(r["category"] == "diagnostic" for r in refusals)


def test_check_eval_run_refuses_diagnostic_variant():
    refusals = gate_mod.check_eval_run(
        _release_report(), _release_request({"variants": ["end_to_end", "gold_text"]})
    )
    assert any(r["category"] == "diagnostic" for r in refusals)


def test_check_eval_run_refuses_review_required():
    refusals = gate_mod.check_eval_run(
        _release_report({"gate": "review_required", "exit_code": 4}), _release_request()
    )
    assert any(r["category"] == "review_required" for r in refusals)


def test_check_eval_run_refuses_single_quality():
    refusals = gate_mod.check_eval_run(
        _release_report(), _release_request({"qualities": ["standard"]})
    )
    assert any(r["category"] == "missing_item" and r["item"] == "qualities"
               for r in refusals)


# --------------------------------------------------------------------------
# Human binding
# --------------------------------------------------------------------------

def _complete_sample(actual_sha256):
    return {
        "feature": "subtitle",
        "sample_id": "sub-01",
        "quality": "standard",
        "status": "complete",
        "metrics": {"rubric": {"missing_human": False}},
    }


def test_check_human_refuses_missing_file(tmp_path):
    report = {"samples": [_complete_sample("x")], "counts": {"missing_human": 0}}
    refusals = gate_mod.check_human(tmp_path, report)
    assert any(r["category"] == "missing_human" for r in refusals)


def test_check_human_refuses_unbound_hash(tmp_path):
    run = tmp_path / "run"
    sample_dir = run / "samples" / "subtitle" / "sub-01" / "standard"
    sample_dir.mkdir(parents=True)
    actual = sample_dir / "actual.json"
    actual.write_text('{"segments": []}', encoding="utf-8")
    authoritative = _sha(b'{"segments": []}')
    (run / "human.jsonl").write_text(
        json.dumps({"feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
                    "actual_sha256": "0" * 64})
        + "\n",
        encoding="utf-8",
    )
    report = {"samples": [_complete_sample(authoritative)], "counts": {"missing_human": 0}}
    refusals = gate_mod.check_human(run, report)
    assert any(r["category"] == "missing_human" for r in refusals)


def test_check_human_passes_bound_hash(tmp_path):
    run = tmp_path / "run"
    sample_dir = run / "samples" / "subtitle" / "sub-01" / "standard"
    sample_dir.mkdir(parents=True)
    actual = sample_dir / "actual.json"
    actual.write_text('{"segments": []}', encoding="utf-8")
    authoritative = _sha(b'{"segments": []}')
    (run / "human.jsonl").write_text(
        json.dumps({"feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
                    "actual_sha256": authoritative})
        + "\n",
        encoding="utf-8",
    )
    report = {"samples": [_complete_sample(authoritative)], "counts": {"missing_human": 0}}
    refusals = gate_mod.check_human(run, report)
    assert refusals == []


# --------------------------------------------------------------------------
# Frozen manifest and package bytes
# --------------------------------------------------------------------------

def _write_frozen_manifest(repo_root, *, windows="not-verified"):
    artifact_a = repo_root / "artifacts" / "Transly-A.zip"
    artifact_b = repo_root / "artifacts" / "Transly-B.zip"
    artifact_a.parent.mkdir(parents=True)
    artifact_a.write_bytes(b"A-package")
    artifact_b.write_bytes(b"B-package")
    sha_a = _sha(b"A-package")
    sha_b = _sha(b"B-package")
    manifest = {
        "schema_version": 1,
        "packages": {
            "darwin-aarch64": {
                "status": "frozen",
                "variants": {
                    "A": {"artifact": "artifacts/Transly-A.zip", "artifact_sha256": sha_a,
                          "build_id": "build-A"},
                    "B": {"artifact": "artifacts/Transly-B.zip", "artifact_sha256": sha_b,
                          "build_id": "build-B"},
                },
            },
            "windows-x86_64": {
                "status": windows,
                **(
                    {
                        "variants": {
                            "A": {"artifact": "artifacts/Transly-A.zip",
                                  "artifact_sha256": sha_a, "build_id": "build-A"},
                            "B": {"artifact": "artifacts/Transly-B.zip",
                                  "artifact_sha256": sha_b, "build_id": "build-B"},
                        }
                    }
                    if windows == "frozen"
                    else {"reasons": ["no Windows host"]}
                ),
            },
        },
    }
    frozen = repo_root / "verification" / "packaging" / "frozen-packages.json"
    frozen.parent.mkdir(parents=True)
    frozen.write_text(json.dumps(manifest), encoding="utf-8")
    return manifest, frozen, sha_a, sha_b


def test_check_frozen_packages_refuses_not_verified_backend(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path)
    _, refusals = gate_mod.check_frozen_packages(frozen, tmp_path)
    assert any(r["category"] == "not_verified_backend" for r in refusals)


def test_check_package_refuses_sha_mismatch(tmp_path):
    manifest, frozen, sha_a, _ = _write_frozen_manifest(tmp_path)
    bad = tmp_path / "bad.zip"
    bad.write_bytes(b"not-the-frozen-bytes")
    refusals = gate_mod.check_package([bad], frozen, tmp_path)
    assert any(r["category"] == "package_mismatch" for r in refusals)


def test_check_package_accepts_frozen_artifact(tmp_path):
    _, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path)
    refusals = gate_mod.check_package(
        [tmp_path / "artifacts" / "Transly-A.zip"], frozen, tmp_path
    )
    assert refusals == []


# --------------------------------------------------------------------------
# Full gate integration: refusal and pass paths
# --------------------------------------------------------------------------

def _write_release_run(repo_root, run_id, *, gate="pass", status="complete"):
    run = repo_root / "eval" / "eval-runs" / run_id
    sample_dir = run / "samples" / "subtitle" / "sub-01" / "standard"
    sample_dir.mkdir(parents=True)
    actual = sample_dir / "actual.json"
    actual.write_text('{"segments": []}', encoding="utf-8")
    authoritative = _sha(b'{"segments": []}')
    report = {
        "schema_version": 1,
        "run_id": run_id,
        "suite": "full",
        "status": status,
        "gate": gate,
        "exit_code": 0 if gate == "pass" else 4,
        "corpus_sha256": F_CORPUS,
        "policy_sha256": F_POLICY,
        "baseline_id": "b1",
        "platform": {"os": "macos", "arch": "arm64", "backend": "metal"},
        "counts": {"missing_human": 0},
        "human": {"sha256": None},
        "samples": [
            {
                "feature": "subtitle",
                "sample_id": "sub-01",
                "quality": "standard",
                "status": "complete",
                "actual_sha256": authoritative,
                "metrics": {"rubric": {"missing_human": False}},
            }
        ],
    }
    request = {
        "purpose": "release",
        "suite": "full",
        "features": ["subtitle", "comic", "web", "pdf"],
        "qualities": ["fast", "standard", "refined"],
        "variants": ["end_to_end"],
        "baseline_id": "b1",
        "candidate": {
            "working_tree_sha256": F_TREE,
            "model_files": [{"path": "weights.bin", "sha256": _sha(b"weights")}],
            "prompt_sha256": F_PROMPT,
            "chat_template_sha256": F_TEMPLATE,
        },
    }
    (run / "report.json").write_text(json.dumps(report), encoding="utf-8")
    (run / "request.json").write_text(json.dumps(request), encoding="utf-8")
    human = {"feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
             "actual_sha256": authoritative}
    (run / "human.jsonl").write_text(json.dumps(human) + "\n", encoding="utf-8")
    (repo_root / "weights.bin").write_bytes(b"weights")
    # Baseline matching current corpus/policy/backend.
    baseline = repo_root / "eval" / "baselines" / "b1"
    baseline.mkdir(parents=True)
    (baseline / "report.json").write_text(
        json.dumps(
            {
                "gate": "pass",
                "status": "complete",
                "corpus_sha256": F_CORPUS,
                "policy_sha256": F_POLICY,
                "platform": {"backend": "metal"},
            }
        ),
        encoding="utf-8",
    )
    return run, authoritative


def _write_desktop_evidence(repo_root, build_id):
    e2e = repo_root / "verification" / "desktop" / "e2e"
    e2e.mkdir(parents=True)
    (e2e / "host-report.json").write_text(
        json.dumps({"build_id": build_id, "results": [{"name": "H0", "ok": True}]}),
        encoding="utf-8",
    )


def test_gate_pass_path_with_complete_fixture(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run, _ = _write_release_run(tmp_path, "release-full-001")
    _write_desktop_evidence(tmp_path, "build-A")
    decision = gate_mod.gate(
        frozen_path=frozen,
        package_paths=[tmp_path / "artifacts" / "Transly-A.zip"],
        eval_run=run,
        desktop_evidence=tmp_path / "verification" / "desktop",
        repo_root=tmp_path,
    )
    assert decision["gate"] == "pass"
    assert decision["release_list"] is not None
    assert decision["release_list"]["packages"]


def test_gate_refuses_incomplete_run_and_never_lists(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run, _ = _write_release_run(tmp_path, "release-full-001", gate="review_required")
    _write_desktop_evidence(tmp_path, "build-A")
    decision = gate_mod.gate(
        frozen_path=frozen,
        package_paths=[tmp_path / "artifacts" / "Transly-A.zip"],
        eval_run=run,
        desktop_evidence=tmp_path / "verification" / "desktop",
        repo_root=tmp_path,
    )
    assert decision["gate"] == "refused"
    assert decision["release_list"] is None
    assert any(r["category"] == "review_required" for r in decision["refusals"])


def test_gate_refuses_fingerprint_change_invalidates_old_report(tmp_path, monkeypatch):
    # A controlled-file change (policy here) makes the old report's recorded
    # policy hash stale, so the gate refuses instead of releasing.
    _pin_fingerprints(monkeypatch, policy=F_POLICY)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run, _ = _write_release_run(tmp_path, "release-full-001")
    _write_desktop_evidence(tmp_path, "build-A")
    # The run still records the old policy; the working tree now differs.
    monkeypatch.setattr(gate_mod, "policy_fingerprint", lambda root: "1" * 64)
    decision = gate_mod.gate(
        frozen_path=frozen,
        package_paths=[tmp_path / "artifacts" / "Transly-A.zip"],
        eval_run=run,
        desktop_evidence=tmp_path / "verification" / "desktop",
        repo_root=tmp_path,
    )
    assert decision["gate"] == "refused"
    assert decision["release_list"] is None
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "policy"
               for r in decision["refusals"])
