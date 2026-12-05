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

# One corpus sample per feature is enough to prove the coverage matrix: the
# gate must require all four features × three tiers × the expected sample IDs,
# and a report missing any of them is refused.
TEST_CORPUS_IDS = {
    "subtitle": {"sub-01"},
    "comic": {"com-01"},
    "web": {"web-01"},
    "pdf": {"pdf-01"},
}

FEATURES = ("subtitle", "comic", "web", "pdf")
QUALITIES = ("fast", "standard", "refined")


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
    monkeypatch.setattr(
        gate_mod, "corpus_sample_ids",
        lambda root: {k: set(v) for k, v in TEST_CORPUS_IDS.items()},
    )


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
    candidate = {
        "working_tree_sha256": F_TREE,
        "model_files": [{"path": "w.bin", "sha256": _sha(b"weights")}],
        "prompt_sha256": F_PROMPT,
        "chat_template_sha256": F_TEMPLATE,
    }
    report = {
        "run_id": "r1",
        "corpus_sha256": F_CORPUS,
        "policy_sha256": F_POLICY,
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
    }
    request = {
        "run_id": "r1",
        "policy": {"path": "eval/policy/v1.json", "sha256": F_POLICY},
        "candidate": candidate,
    }
    (tmp_path / "w.bin").write_bytes(b"weights")
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert refusals == []


def test_check_fingerprints_refuses_corpus_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": "9" * 64, "policy_sha256": F_POLICY}
    request = {"candidate": {"working_tree_sha256": F_TREE}}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "corpus"
               for r in refusals)


def test_check_fingerprints_refuses_policy_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"corpus_sha256": F_CORPUS, "policy_sha256": "9" * 64}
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


def test_check_fingerprints_refuses_missing_report_hashes(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    candidate = {"working_tree_sha256": F_TREE}
    report = {
        "run_id": "r1",
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
    }
    request = {"run_id": "r1", "candidate": candidate}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "missing_item" and r["item"] == "corpus" for r in refusals)
    assert any(r["category"] == "missing_item" and r["item"] == "policy" for r in refusals)
    assert any(r["category"] == "missing_item" and r["item"] == "request.policy.sha256"
               for r in refusals)


def test_check_fingerprints_refuses_request_policy_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    candidate = {
        "working_tree_sha256": F_TREE,
        "model_files": [{"path": "w.bin", "sha256": _sha(b"w")}],
        "prompt_sha256": F_PROMPT,
        "chat_template_sha256": F_TEMPLATE,
    }
    report = {
        "run_id": "r1",
        "corpus_sha256": F_CORPUS,
        "policy_sha256": F_POLICY,
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
    }
    request = {
        "run_id": "r1",
        "policy": {"path": "eval/policy/v1.json", "sha256": "9" * 64},
        "candidate": candidate,
    }
    (tmp_path / "w.bin").write_bytes(b"w")
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch"
               and r["item"] == "request.policy.sha256" for r in refusals)


def test_check_fingerprints_refuses_rebound_request(tmp_path, monkeypatch):
    # A re-pinned request (candidate edited) over an old report must refuse.
    _pin_fingerprints(monkeypatch)
    candidate = {
        "working_tree_sha256": F_TREE,
        "model_files": [{"path": "w.bin", "sha256": _sha(b"w")}],
        "prompt_sha256": F_PROMPT,
        "chat_template_sha256": F_TEMPLATE,
    }
    report = {
        "run_id": "r1",
        "corpus_sha256": F_CORPUS,
        "policy_sha256": F_POLICY,
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
    }
    repinned = dict(candidate, working_tree_sha256="0" * 64)
    request = {
        "run_id": "r1",
        "policy": {"path": "eval/policy/v1.json", "sha256": F_POLICY},
        "candidate": repinned,
    }
    (tmp_path / "w.bin").write_bytes(b"w")
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch"
               and r["item"] == "candidate_sha256" for r in refusals)


def test_check_fingerprints_refuses_run_id_mismatch(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    candidate = {"working_tree_sha256": F_TREE}
    report = {
        "run_id": "r1",
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
    }
    request = {"run_id": "r2", "candidate": candidate}
    refusals, _ = gate_mod.check_fingerprints(tmp_path, report, request)
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "run_id"
               for r in refusals)


# --------------------------------------------------------------------------
# Eval run refusal classes
# --------------------------------------------------------------------------

def _release_report(overrides=None):
    report = {
        "suite": "full",
        "status": "complete",
        "gate": "pass",
        "exit_code": 0,
        "network": "none",
        "provider_override": None,
        "platform": {"backend": "metal"},
    }
    if overrides:
        report.update(overrides)
    return report


def _release_request(overrides=None):
    request = {
        "run_id": "release-full-001",
        "purpose": "release",
        "features": ["subtitle", "comic", "web", "pdf"],
        "qualities": ["fast", "standard", "refined"],
        "variants": ["end_to_end"],
        "baseline_id": "b1",
        "policy": {"path": "eval/policy/v1.json", "sha256": F_POLICY},
        "runtime": {"network": "none"},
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


def test_check_eval_run_refuses_cloud_override():
    refusals = gate_mod.check_eval_run(
        _release_report(
            {"provider_override": {"provider": "hunyuan", "local": False,
                                   "test_override": True}}
        ),
        _release_request(),
    )
    assert any(r["category"] == "cloud_override" and r["item"] == "provider_override"
               for r in refusals)


def test_check_eval_run_refuses_network_allow():
    refusals = gate_mod.check_eval_run(
        _release_report({"network": "allow"}), _release_request()
    )
    assert any(r["category"] == "cloud_override" and r["item"] == "network"
               for r in refusals)


# --------------------------------------------------------------------------
# Coverage
# --------------------------------------------------------------------------

def test_check_coverage_passes_full(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    samples = [
        {"feature": feature, "sample_id": sample_id, "quality": quality,
         "status": "complete"}
        for feature, ids in TEST_CORPUS_IDS.items()
        for sample_id in ids
        for quality in QUALITIES
    ]
    refusals = gate_mod.check_coverage(tmp_path, {"samples": samples})
    assert refusals == []


def test_check_coverage_refuses_partial_samples(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    report = {"samples": [
        {"feature": "subtitle", "sample_id": "sub-01", "quality": "standard",
         "status": "complete"},
    ]}
    refusals = gate_mod.check_coverage(tmp_path, report)
    assert any(r["item"] == "comic/com-01/fast" for r in refusals)
    assert any(r["item"] == "subtitle/sub-01/refined" for r in refusals)


def test_check_coverage_refuses_incomplete_sample(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    samples = [
        {"feature": feature, "sample_id": sample_id, "quality": quality,
         "status": "complete"}
        for feature, ids in TEST_CORPUS_IDS.items()
        for sample_id in ids
        for quality in QUALITIES
    ]
    samples[0]["status"] = "incomplete"
    refusals = gate_mod.check_coverage(tmp_path, {"samples": samples})
    assert any(r["category"] == "missing_item"
               and r["item"] == f"{samples[0]['feature']}/{samples[0]['sample_id']}/"
                                f"{samples[0]['quality']}"
               for r in refusals)


def test_check_coverage_refuses_corpus_bridge_unavailable(tmp_path, monkeypatch):
    # If eval/corpus.py cannot import, membership is unknowable. The gate must
    # refuse rather than fall back to the report's own sample list.
    _pin_fingerprints(monkeypatch)
    monkeypatch.setattr(gate_mod, "FIXTURES", None)
    samples = [
        {"feature": feature, "sample_id": sample_id, "quality": quality,
         "status": "complete"}
        for feature, ids in TEST_CORPUS_IDS.items()
        for sample_id in ids
        for quality in QUALITIES
    ]
    refusals = gate_mod.check_coverage(tmp_path, {"samples": samples})
    assert any(r["category"] == "missing_item" and r["item"] == "corpus_bridge"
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
        "source_commit": "test-commit",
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

def _candidate():
    return {
        "working_tree_sha256": F_TREE,
        "model_files": [{"path": "weights.bin", "sha256": _sha(b"weights")}],
        "prompt_sha256": F_PROMPT,
        "chat_template_sha256": F_TEMPLATE,
    }


def _write_release_run(repo_root, run_id, *, gate="pass", status="complete",
                       platform=None, baseline_id="b1", candidate=None):
    platform = platform or {"os": "macos", "arch": "arm64", "backend": "metal"}
    candidate = candidate if candidate is not None else _candidate()
    run = repo_root / "eval" / "eval-runs" / run_id
    samples = []
    for feature, ids in TEST_CORPUS_IDS.items():
        for sample_id in sorted(ids):
            for quality in QUALITIES:
                sample_dir = run / "samples" / feature / sample_id / quality
                sample_dir.mkdir(parents=True)
                actual = sample_dir / "actual.json"
                actual.write_text(
                    json.dumps({"feature": feature, "sample_id": sample_id,
                                "quality": quality}),
                    encoding="utf-8",
                )
                samples.append(
                    {
                        "feature": feature,
                        "sample_id": sample_id,
                        "quality": quality,
                        "status": "complete",
                        "actual_sha256": _sha(actual.read_bytes()),
                        "metrics": {"rubric": {"missing_human": False}},
                    }
                )
    report = {
        "schema_version": 1,
        "run_id": run_id,
        "suite": "full",
        "status": status,
        "gate": gate,
        "exit_code": 0 if gate == "pass" else 4,
        "network": "none",
        "provider_override": None,
        "corpus_sha256": F_CORPUS,
        "policy_sha256": F_POLICY,
        "candidate_sha256": _sha(gate_mod._canonical(candidate)),
        "baseline_id": baseline_id,
        "platform": platform,
        "counts": {"missing_human": 0},
        "human": {"sha256": None},
        "samples": samples,
    }
    request = {
        "version": 1,
        "run_id": run_id,
        "purpose": "release",
        "suite": "full",
        "features": list(FEATURES),
        "qualities": list(QUALITIES),
        "variants": ["end_to_end"],
        "policy": {"path": "eval/policy/v1.json", "sha256": F_POLICY},
        "baseline_id": baseline_id,
        "candidate": candidate,
        "runtime": {"network": "none"},
    }
    (run / "report.json").write_text(json.dumps(report), encoding="utf-8")
    (run / "request.json").write_text(json.dumps(request), encoding="utf-8")
    human_lines = [
        json.dumps({"feature": s["feature"], "sample_id": s["sample_id"],
                    "quality": s["quality"], "actual_sha256": s["actual_sha256"]})
        for s in samples
    ]
    (run / "human.jsonl").write_text("\n".join(human_lines) + "\n", encoding="utf-8")
    (repo_root / "weights.bin").write_bytes(b"weights")
    # Baseline matching current corpus/policy/backend.
    baseline = repo_root / "eval" / "baselines" / baseline_id
    baseline.mkdir(parents=True, exist_ok=True)
    (baseline / "report.json").write_text(
        json.dumps(
            {
                "gate": "pass",
                "status": "complete",
                "corpus_sha256": F_CORPUS,
                "policy_sha256": F_POLICY,
                "platform": {"backend": platform["backend"]},
            }
        ),
        encoding="utf-8",
    )
    return run, samples


def _full_scenario_matrix():
    return {
        f"D{index:02d}": {"status": "pass", "detail": "verified on device"}
        for index in range(1, 19)
    }


def _write_t28_evidence(repo_root, manifest, *, commit=None, scenarios=None,
                        device="darwin-aarch64", build_id=None,
                        drop_build_id=False, drop_scenarios=False):
    commit = commit if commit is not None else manifest.get("source_commit", "test-commit")
    device_dir = repo_root / "verification" / "desktop" / device
    device_dir.mkdir(parents=True, exist_ok=True)
    packages = {}
    for platform, entry in manifest["packages"].items():
        if entry.get("status") == "frozen":
            variants = {}
            for variant, record in entry["variants"].items():
                item = {"ok": True, "source_commit": commit}
                if drop_build_id:
                    item["expected_build_id"] = record.get("build_id")
                else:
                    item["build_id"] = (
                        build_id if build_id is not None else record.get("build_id")
                    )
                variants[variant] = item
            packages[platform] = {"status": "frozen", "variants": variants}
        else:
            packages[platform] = {
                "status": entry.get("status"),
                "reasons": entry.get("reasons", []),
            }
    if scenarios is None:
        scenarios = {
            **_full_scenario_matrix(),
            "_meta": {"host": "test-host", "note": "matrix metadata, not a scenario"},
        }
    evidence = {
        "ticket": "T28",
        "frozen_packages": {"source_commit": commit, "schema_version": 1},
        "packages": packages,
        "scenarios": scenarios,
    }
    if drop_scenarios:
        del evidence["scenarios"]
    (device_dir / "evidence.json").write_text(json.dumps(evidence), encoding="utf-8")
    return device_dir / "evidence.json"


def _gate_call(gate_mod, frozen, tmp_path, runs):
    return gate_mod.gate(
        frozen_path=frozen,
        package_paths=[tmp_path / "artifacts" / "Transly-A.zip"],
        eval_runs=runs,
        desktop_evidence=tmp_path / "verification" / "desktop",
        repo_root=tmp_path,
    )


def test_gate_pass_path_with_complete_fixture(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run_darwin, _ = _write_release_run(
        tmp_path, "release-darwin", platform={"os": "macos", "arch": "arm64",
                                              "backend": "metal"}, baseline_id="b1-metal",
    )
    run_windows, _ = _write_release_run(
        tmp_path, "release-windows", platform={"os": "windows", "arch": "x86_64",
                                               "backend": "cuda"}, baseline_id="b1-cuda",
    )
    _write_t28_evidence(tmp_path, manifest)
    decision = _gate_call(gate_mod, frozen, tmp_path, [run_darwin, run_windows])
    assert decision["gate"] == "pass"
    assert decision["release_list"] is not None
    assert decision["release_list"]["packages"]


def test_gate_refuses_incomplete_run_and_never_lists(tmp_path, monkeypatch):
    _pin_fingerprints(monkeypatch)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run, _ = _write_release_run(tmp_path, "release-full-001", gate="review_required")
    _write_t28_evidence(tmp_path, manifest)
    decision = _gate_call(gate_mod, frozen, tmp_path, [run])
    assert decision["gate"] == "refused"
    assert decision["release_list"] is None
    assert any(r["category"] == "review_required" for r in decision["refusals"])


def test_gate_refuses_fingerprint_change_invalidates_old_report(tmp_path, monkeypatch):
    # A controlled-file change (policy here) makes the old report's recorded
    # policy hash stale, so the gate refuses instead of releasing.
    _pin_fingerprints(monkeypatch, policy=F_POLICY)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run, _ = _write_release_run(tmp_path, "release-full-001")
    _write_t28_evidence(tmp_path, manifest)
    # The run still records the old policy; the working tree now differs.
    monkeypatch.setattr(gate_mod, "policy_fingerprint", lambda root: "1" * 64)
    decision = _gate_call(gate_mod, frozen, tmp_path, [run])
    assert decision["gate"] == "refused"
    assert decision["release_list"] is None
    assert any(r["category"] == "fingerprint_mismatch" and r["item"] == "policy"
               for r in decision["refusals"])


def test_gate_refuses_missing_backend_evidence(tmp_path, monkeypatch):
    # Both platforms frozen, but only a darwin metal eval run: the Windows
    # packages must not be authorized without their own eval evidence.
    _pin_fingerprints(monkeypatch)
    manifest, frozen, sha_a, sha_b = _write_frozen_manifest(tmp_path, windows="frozen")
    run_darwin, _ = _write_release_run(tmp_path, "release-darwin")
    _write_t28_evidence(tmp_path, manifest)
    decision = _gate_call(gate_mod, frozen, tmp_path, [run_darwin])
    assert decision["gate"] == "refused"
    assert decision["release_list"] is None
    assert any(r["category"] == "not_verified_backend" and r["item"] == "windows-x86_64"
               for r in decision["refusals"])


def test_check_desktop_evidence_refuses_stale(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, commit="f43c0f6")
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "stale" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_refuses_not_verified_scenario(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, scenarios={
        **_full_scenario_matrix(),
        "D01": {"status": "not-verified", "reason": "no real device"},
    })
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and r["item"] == "scenario D01"
               for r in refusals)


def test_check_desktop_evidence_refuses_failed_scenario(tmp_path):
    # Only "pass" authorizes release; a positively failed scenario is refused
    # just like not-verified.
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, scenarios={
        **_full_scenario_matrix(),
        "D01": {"status": "fail", "reason": "app crashed on launch"},
    })
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and r["item"] == "scenario D01"
               and "'fail'" in r["reason"] for r in refusals)


def test_check_desktop_evidence_refuses_empty_scenarios(tmp_path):
    # An empty matrix would make every scenario vacuously pass, so it is refused
    # rather than silently authorizing a release.
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, scenarios={})
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "no scenario matrix" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_refuses_missing_scenarios(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, drop_scenarios=True)
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "no scenario matrix" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_refuses_incomplete_scenarios(tmp_path):
    # A matrix that drops D02-D18 must not pass on the strength of D01 alone.
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, scenarios={
        "D01": {"status": "pass", "detail": "verified on device"},
        "_meta": {"host": "test-host"},
    })
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "incomplete" in r["reason"]
               and "D02" in r["reason"] and "D18" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_accepts_complete_matrix(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest)
    assert gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    ) == []


def test_check_desktop_evidence_refuses_missing_build_id(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, drop_build_id=True)
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "no build_id" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_refuses_mismatched_build_id(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    _write_t28_evidence(tmp_path, manifest, build_id="some-older-build")
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" and "!= frozen" in r["reason"]
               for r in refusals)


def test_check_desktop_evidence_refuses_missing(tmp_path):
    manifest, frozen, _, _ = _write_frozen_manifest(tmp_path, windows="frozen")
    refusals = gate_mod.check_desktop_evidence(
        tmp_path / "verification" / "desktop", manifest
    )
    assert any(r["category"] == "desktop_evidence" for r in refusals)


def test_cli_refuses_repo_root_override(tmp_path):
    # The release CLI must gate the real checkout; a --repo-root override would
    # let a caller point checks at a different tree, so it is not accepted.
    argv = [
        "--frozen-packages", str(tmp_path / "frozen-packages.json"),
        "--desktop-evidence", str(tmp_path / "desktop"),
        "--packaging-evidence", str(tmp_path / "packaging"),
        "--repo-root", str(tmp_path),
    ]
    with pytest.raises(SystemExit) as excinfo:
        gate_mod.main(argv)
    assert excinfo.value.code == 2
