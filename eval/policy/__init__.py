"""Machine-readable eval policy (docs/design/17-eval.md #17, Q01-Q07)."""

from .loader import PolicyError, gate, is_comet_calibrated, load_policy, policy_sha256
from .reference import GATE_IDS, QUALITIES, frozen_policy

__all__ = [
    "GATE_IDS",
    "QUALITIES",
    "PolicyError",
    "frozen_policy",
    "gate",
    "is_comet_calibrated",
    "load_policy",
    "policy_sha256",
]
