"""Policy tests (T27): Q01-Q07 transcription and tamper detection."""

import copy
import json
from pathlib import Path

import pytest

from policy import PolicyError, gate, is_comet_calibrated, load_policy, policy_sha256
from policy.reference import GATE_IDS, frozen_policy

POLICY_PATH = Path(__file__).resolve().parents[1] / "policy" / "v1.json"


def test_policy_loads_and_matches_frozen_transcription():
    policy = load_policy(POLICY_PATH)
    frozen = frozen_policy()
    assert policy["gates"] == frozen["gates"]
    assert policy["chrf"] == frozen["chrf"]
    assert policy["comet"] == frozen["comet"]
    assert is_comet_calibrated(policy) is False


def test_policy_has_all_seven_gates():
    policy = load_policy(POLICY_PATH)
    assert set(policy["gates"].keys()) == set(GATE_IDS)


def test_q01_q07_absolute_thresholds_frozen():
    policy = load_policy(POLICY_PATH)
    # Spot-check the headline numbers against spec.md Q01-Q07.
    q01 = gate(policy, "Q01")["absolute"]
    assert q01["fast_feature_mean"] == 3.5
    assert q01["standard_feature_mean"] == 4.0
    assert q01["refined_feature_mean"] == 4.2
    assert q01["per_sample_faithfulness"] == 3.0
    assert q01["critical_tolerance"] == 0

    q02 = gate(policy, "Q02")["absolute"]
    assert q02["subtitle_per_sample"] == 0.90
    assert q02["comic_per_sample"] == 0.90
    assert q02["web_per_sample"] == 0.85
    assert q02["pdf_per_sample"] == 0.85
    assert q02["preferred_target_hit_rate"] == 1.0

    q04 = gate(policy, "Q04")["absolute"]
    assert q04["ja_clean_cer"] == 0.12
    assert q04["ja_noisy_cer"] == 0.20
    assert q04["en_clean_wer"] == 0.10
    assert q04["en_noisy_wer"] == 0.20

    q06 = gate(policy, "Q06")["absolute"]
    assert q06["comic_cer"] == 0.08
    assert q06["scanned_pdf_cer"] == 0.05
    assert q06["born_digital_pdf_cer"] == 0.01

    q07 = gate(policy, "Q07")["absolute"]
    assert q07["fill_iou_feature_mean"] == 0.85
    assert q07["overflow_pixel_rate"] == 0.005
    assert q07["overflow_block_rate"] == 0.02


def _write_tampered(tmp_path, mutate):
    data = json.loads(POLICY_PATH.read_text(encoding="utf-8"))
    mutate(data)
    path = tmp_path / "v1.json"
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


def test_rewritten_threshold_value_fails(tmp_path):
    path = _write_tampered(
        tmp_path, lambda d: d["gates"]["Q06"]["absolute"].__setitem__("comic_cer", 0.5)
    )
    with pytest.raises(PolicyError):
        load_policy(path)


def test_missing_gate_fails(tmp_path):
    path = _write_tampered(tmp_path, lambda d: d["gates"].pop("Q03"))
    with pytest.raises(PolicyError):
        load_policy(path)


def test_unexpected_key_fails(tmp_path):
    path = _write_tampered(tmp_path, lambda d: d["gates"]["Q01"].__setitem__("extra", 1))
    with pytest.raises(PolicyError):
        load_policy(path)


def test_comet_calibration_flag_is_enforced(tmp_path):
    path = _write_tampered(
        tmp_path, lambda d: d["comet"].__setitem__("calibrated", True)
    )
    with pytest.raises(PolicyError):
        load_policy(path)


def test_policy_sha256_is_stable():
    raw = POLICY_PATH.read_bytes()
    assert policy_sha256(raw) == policy_sha256(raw)


def test_unknown_reference_gate_raises():
    policy = load_policy(POLICY_PATH)
    with pytest.raises(PolicyError):
        gate(policy, "Q99")
