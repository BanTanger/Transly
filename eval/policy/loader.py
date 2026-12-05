"""Load and validate the machine-readable eval policy.

``eval/policy/v1.json`` is the data file. :func:`load_policy` parses it and then
cross-checks every gate against the frozen transcription in
:mod:`policy.reference`. A missing gate or a locally rewritten value raises
:class:`PolicyError`, so the policy cannot drift away from #17 without a code
change.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from . import reference


class PolicyError(ValueError):
    """The policy file does not match the frozen #17 transcription."""


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def policy_sha256(data: bytes) -> str:
    return _sha256_bytes(data)


def _diff(loaded: Any, frozen: Any, path: str) -> list[str]:
    """Return the list of human-readable mismatches between two JSON-ish values."""

    problems: list[str] = []
    if isinstance(frozen, dict):
        if not isinstance(loaded, dict):
            return [f"{path}: expected object, got {type(loaded).__name__}"]
        for key, value in frozen.items():
            if key not in loaded:
                problems.append(f"{path}.{key}: missing")
            else:
                problems.extend(_diff(loaded[key], value, f"{path}.{key}"))
        for key in loaded:
            if key not in frozen:
                problems.append(f"{path}.{key}: unexpected key")
        return problems
    if isinstance(frozen, list):
        if not isinstance(loaded, list) or len(loaded) != len(frozen):
            return [f"{path}: expected list of length {len(frozen)}"]
        for index, (a, b) in enumerate(zip(loaded, frozen)):
            problems.extend(_diff(a, b, f"{path}[{index}]"))
        return problems
    if loaded != frozen:
        return [f"{path}: expected {frozen!r}, got {loaded!r}"]
    return []


def load_policy(path: Path | str) -> dict:
    """Load a policy file and enforce exact agreement with the frozen gates."""

    path = Path(path)
    if not path.is_file():
        raise PolicyError(f"policy file missing: {path}")
    try:
        raw = path.read_bytes()
    except OSError as error:
        raise PolicyError(f"policy file unreadable: {error}") from error
    try:
        policy = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise PolicyError(f"policy file is not valid UTF-8 JSON: {error}") from error
    if not isinstance(policy, dict):
        raise PolicyError("policy file must be a JSON object")

    if policy.get("schema_version") != 1:
        raise PolicyError("policy schema_version must be 1")
    if not isinstance(policy.get("id"), str) or not policy["id"]:
        raise PolicyError("policy id must be a non-empty string")

    problems: list[str] = []
    for section in ("comet", "chrf", "gates"):
        if section not in policy:
            problems.append(f"policy.{section}: missing")
    for gate_id in reference.GATE_IDS:
        if gate_id not in policy.get("gates", {}):
            problems.append(f"policy.gates.{gate_id}: missing")
    if not problems:
        frozen = reference.frozen_policy()
        problems.extend(_diff(policy["comet"], frozen["comet"], "policy.comet"))
        problems.extend(_diff(policy["chrf"], frozen["chrf"], "policy.chrf"))
        problems.extend(_diff(policy["gates"], frozen["gates"], "policy.gates"))
    if problems:
        raise PolicyError(
            "policy does not match the frozen #17 transcription: "
            + "; ".join(problems)
        )

    policy["_sha256"] = _sha256_bytes(raw)
    return policy


def gate(policy: dict, gate_id: str) -> dict:
    """Return one Q gate, raising :class:`PolicyError` when absent."""

    if gate_id not in policy.get("gates", {}):
        raise PolicyError(f"policy has no gate {gate_id}")
    return policy["gates"][gate_id]


def is_comet_calibrated(policy: dict) -> bool:
    return bool(policy.get("comet", {}).get("calibrated", False))


__all__ = [
    "PolicyError",
    "gate",
    "is_comet_calibrated",
    "load_policy",
    "policy_sha256",
]
