"""Acceptance tests for ticket T26: frozen corpus, rights and human golden.

The tests treat eval/corpus as the artifact under test: they recompute suite
membership, quotas and hashes from manifests, and they prove that a missing
asset, right, hash or human record is classified with the design's exit codes.
Human recordings and human review are not available in this repository, so the
corpus must declare those gaps instead of claiming them closed.
"""

import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
EVAL = REPO_ROOT / "eval"
TOOL = EVAL / "tools" / "build-fixtures.py"
CORPUS = EVAL / "corpus"


def _load_tool():
    spec = importlib.util.spec_from_file_location("build_fixtures", TOOL)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIXTURES = _load_tool()


def _copy_eval(tmp_path):
    base = tmp_path / "eval"
    shutil.copytree(CORPUS, base / "corpus")
    shutil.copytree(EVAL / "rights", base / "rights")
    return base


def _validate(eval_root):
    return FIXTURES.validate_corpus(eval_root / "corpus")


def _manifest(eval_root, feature, sid):
    return eval_root / "corpus" / feature / sid / "manifest.json"


def _edit_json(path, mutate):
    data = json.loads(path.read_text(encoding="utf-8"))
    mutate(data)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def _errors(eval_root):
    errors, _gaps, _manifests = _validate(eval_root)
    return errors


def test_full_has_exactly_60_and_core_exactly_40():
    _errors, gaps, manifests = _validate(EVAL)
    full = [m for items in manifests.values() for m in items if "full" in m["suite"]]
    core = [m for items in manifests.values() for m in items if "core" in m["suite"]]
    assert len(full) == 60
    assert len(core) == 40
    assert [len(manifests[f]) for f in FIXTURES.FEATURES] == [20, 20, 10, 10]
    assert sorted(m["id"] for m in core) == sorted(FIXTURES.CORE_IDS["subtitle"]
                                                  + FIXTURES.CORE_IDS["comic"]
                                                  + FIXTURES.CORE_IDS["web"]
                                                  + FIXTURES.CORE_IDS["pdf"])
    assert sum(1 for m in full if m["source_language"] == "ja") == 42
    assert sum(1 for m in core if m["source_language"] == "ja") == 30
    assert gaps


def test_frozen_corpus_satisfies_every_contract_check():
    errors, gaps, manifests = _validate(EVAL)
    assert errors == []
    assert manifests
    for manifest in (m for items in manifests.values() for m in items):
        assert manifest["files_sha256"]
        for rel, digest in manifest["files_sha256"].items():
            assert len(digest) == 64
            assert digest == FIXTURES.sha256_file(CORPUS / manifest["feature"]
                                                  / manifest["id"] / rel)


def test_every_sample_declares_its_unverified_human_gap():
    _errors, gaps, manifests = _validate(EVAL)
    for manifest in (m for items in manifests.values() for m in items):
        assert manifest["human_review"]["status"] == "pending"
        assert any(g.startswith("NOT VERIFIED:") for g in manifest["gaps"])
        review = json.loads((CORPUS / manifest["feature"] / manifest["id"]
                             / manifest["human_review"]["record"]).read_text(encoding="utf-8"))
        assert review["status"] == "pending"
        for check in review["checks"]:
            assert check["status"] == "pending"
            assert check["reviewer"] is None
            assert check["method"] is None
    assert any("human" in gap for gap in gaps)


def test_asr_samples_never_ship_fabricated_audio():
    _errors, _gaps, manifests = _validate(EVAL)
    asr = [m for items in manifests.values() for m in items
           if "asr_required" in m["tags"]]
    assert len(asr) == 6
    for manifest in asr:
        assert manifest["recording"]["status"] == "pending_contribution"
        assert manifest["recording"]["synthesis"] is False
        assert not [i for i in manifest["inputs"] if i["role"] == "audio"]
        assert any("human recording not available" in gap for gap in manifest["gaps"])


def test_missing_asset_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    (eval_root / "corpus/comic/com-01/input/page.png").unlink()
    errors = _errors(eval_root)
    assert any("asset missing: input/page.png" in e for e in errors)


def test_missing_hash_entry_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = _manifest(eval_root, "web", "web-01")
    _edit_json(path, lambda m: m["files_sha256"].pop("input/page.html"))
    errors = _errors(eval_root)
    assert any("not covered by files_sha256" in e for e in errors)


def test_hash_mismatch_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    golden = eval_root / "corpus/pdf/pdf-01/golden/content.json"
    golden.write_bytes(golden.read_bytes() + b" ")
    errors = _errors(eval_root)
    assert any("hash does not match file" in e for e in errors)


def test_unhashed_extra_asset_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    (eval_root / "corpus/subtitle/sub-01/input/stray.srt").write_text("x", encoding="utf-8")
    errors = _errors(eval_root)
    assert any("files not covered by files_sha256" in e for e in errors)


def test_missing_rights_record_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    (eval_root / "corpus/web/web-02/rights/declaration.txt").unlink()
    errors = _errors(eval_root)
    assert any("rights file missing" in e for e in errors)


def test_missing_recording_consent_record_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = eval_root / "rights/recordings.json"
    _edit_json(path, lambda d: d.__setitem__(
        "recordings", [e for e in d["recordings"] if e["sample_id"] != "sub-18"]))
    errors = _errors(eval_root)
    assert any("no consent record for sub-18" in e for e in errors)


def test_recording_marked_available_without_consent_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = _manifest(eval_root, "subtitle", "sub-15")
    _edit_json(path, lambda m: m["recording"].update(
        {"status": "available", "consent_record": None}))
    errors = _errors(eval_root)
    assert any("consent record missing" in e for e in errors)


def test_suite_membership_tamper_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = _manifest(eval_root, "comic", "com-19")
    _edit_json(path, lambda m: m.update({"suite": ["core", "full"]}))
    errors = _errors(eval_root)
    assert any("suite" in e and "frozen membership" in e for e in errors)


def test_tts_provenance_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = _manifest(eval_root, "subtitle", "sub-01")
    _edit_json(path, lambda m: m["inputs"][0].update({"provenance": "tts"}))
    errors = _errors(eval_root)
    assert any("banned provenance 'tts'" in e for e in errors)


def test_model_judge_review_is_rejected(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = eval_root / "corpus/comic/com-01/golden/review.json"
    _edit_json(path, lambda r: r["checks"][0].update(
        {"status": "approved", "method": "model_judge", "reviewer": "llm-panel",
         "reviewed_at": "2026-12-05"}))
    errors = _errors(eval_root)
    assert any("review method 'model_judge' is not human work" in e for e in errors)
    assert any("reviewer 'llm-panel' is not a human name" in e for e in errors)


def test_synthetic_reference_author_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = _manifest(eval_root, "pdf", "pdf-03")
    _edit_json(path, lambda m: m["golden"].update(
        {"reference_author": "model: tts-renderer"}))
    errors = _errors(eval_root)
    assert any("synthetic or model source" in e for e in errors)


def test_review_must_bind_to_frozen_golden(tmp_path):
    eval_root = _copy_eval(tmp_path)
    path = eval_root / "corpus/web/web-03/golden/review.json"
    _edit_json(path, lambda r: r["checks"][0].update(
        {"status": "approved", "method": "human", "reviewer": "A. Reviewer",
         "reviewed_at": "2026-12-05", "golden_sha256": "0" * 64}))
    errors = _errors(eval_root)
    assert any("not bound to the frozen golden" in e for e in errors)


def test_corrupted_pdf_structure_is_e_input(tmp_path):
    eval_root = _copy_eval(tmp_path)
    pdf = eval_root / "corpus/pdf/pdf-02/input/document.pdf"
    data = pdf.read_bytes()
    pdf.write_bytes(data.replace(b"startxref", b"startxrex", 1))
    errors = _errors(eval_root)
    assert any("missing xref/trailer" in e or "startxref" in e for e in errors)


def test_cli_reports_e_input_exit_code(tmp_path):
    base = tmp_path / "eval"
    shutil.copytree(EVAL / "tools", base / "tools")
    shutil.copytree(CORPUS, base / "corpus")
    shutil.copytree(EVAL / "rights", base / "rights")
    (base / "corpus/subtitle/sub-02/input/dialogue.srt").unlink()
    completed = subprocess.run(
        [sys.executable, str(base / "tools/build-fixtures.py"), "--validate-only"],
        cwd=str(tmp_path), capture_output=True, text=True, timeout=300)
    assert completed.returncode == 2, completed.stderr
    payload = json.loads(completed.stdout)
    assert payload["code"] == "E_INPUT"
    assert any("asset missing: input/dialogue.srt" in e for e in payload["errors"])


def test_require_reviewed_returns_e_review_required():
    completed = subprocess.run(
        [sys.executable, str(TOOL), "--validate-only", "--require-reviewed"],
        cwd=REPO_ROOT, capture_output=True, text=True, timeout=300)
    assert completed.returncode == 4, completed.stderr
    payload = json.loads(completed.stdout)
    assert payload["code"] == "E_REVIEW_REQUIRED"
    assert payload["status"] == "review_required"
    assert payload["pending_count"] == len(payload["pending"])
    assert any("NOT VERIFIED: human" in item for item in payload["pending"])
    assert any("operator signoff pending" in item for item in payload["pending"])


def test_validate_only_reports_e_input_exit_code(tmp_path):
    eval_root = _copy_eval(tmp_path)
    # The CLI resolves paths from its own location, so mutate the real corpus copy
    # under a temporary eval tree and point the tool at it through a symlinked root.
    (eval_root / "corpus/subtitle/sub-02/input/dialogue.srt").unlink()
    script = tmp_path / "run_validate.py"
    script.write_text(
        "import importlib.util, sys\n"
        "spec = importlib.util.spec_from_file_location('bf', sys.argv[1])\n"
        "m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)\n"
        "errors, gaps, manifests = m.validate_corpus(__import__('pathlib').Path(sys.argv[2]))\n"
        "print(m.json.dumps({'errors': errors}))\n"
        "raise SystemExit(2 if errors else 0)\n",
        encoding="utf-8")
    completed = subprocess.run([sys.executable, str(script), str(TOOL),
                                str(eval_root / "corpus")],
                               cwd=str(tmp_path), capture_output=True, text=True)
    assert completed.returncode == 2, completed.stderr
    assert "asset missing: input/dialogue.srt" in completed.stdout


def test_rebuild_is_byte_identical():
    completed = subprocess.run([sys.executable, str(TOOL), "--verify"],
                               cwd=REPO_ROOT, capture_output=True, text=True, timeout=900)
    assert completed.returncode == 0, completed.stdout + completed.stderr
    payload = json.loads(completed.stdout)
    assert payload["status"] == "ok"
    assert payload["counts"] == {"full": 60, "core": 40}


def test_fingerprint_tracks_manifest_content(tmp_path):
    eval_root = _copy_eval(tmp_path)
    before = FIXTURES.corpus_fingerprint(eval_root / "corpus")
    path = _manifest(eval_root, "subtitle", "sub-03")
    _edit_json(path, lambda m: m.update({"diffculty_typo": 1}))
    assert FIXTURES.corpus_fingerprint(eval_root / "corpus") != before
