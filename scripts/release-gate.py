#!/usr/bin/env python3
"""Release gate (T30): decide whether a frozen build may ship.

Implements docs/design/17-eval.md §流程 steps 6-9 and the T30 acceptance
"release-gate 核对包、模型、prompt、template、corpus、policy 与实际工作树指纹
全部匹配". A release list is printed only when *every* item below passes;
otherwise the gate exits non-zero, classifies the failing item, and never
prints a release list.

Checks (a missing, mismatched or incomplete item is always a refusal):

1. 包 / package      the frozen manifest (verification/packaging/frozen-packages.json)
                     is sound, every platform is frozen (no ``not-verified`` entry),
                     and each ``--package`` byte/SHA matches a frozen artifact.
2. 模型 / model      the candidate's ``model_files`` are present on disk and hash
                     to their recorded digests; the model catalog is pinned.
3. 提示 / prompt     ``crates/runtime/src/llm/prompt.rs`` hashes to the candidate's
                     ``prompt_sha256``.
4. 模板 / template   ``catalog/templates/*.jinja`` hash to the candidate's
                     ``chat_template_sha256``.
5. 语料 / corpus     the corpus fingerprint matches the report's ``corpus_sha256``
                     and no human golden (recording / review / signoff) is pending.
6. 门限 / policy     ``eval/policy/v1.json`` hashes to the report's ``policy_sha256``.
7. 工作树             the working-tree fingerprint matches the candidate's
                     ``working_tree_sha256``, so editing any controlled file
                     invalidates an old report.
8. 评测运行           ``purpose=release``, ``suite=full``, all four features, all
                     three quality tiers, ``status=complete``, ``gate=pass``,
                     no diagnostic variant, and a matching baseline. A cloud
                     stand-in (``report.provider_override`` set, or
                     ``report.network != none``) is refused.
9. 人工              every human record is bound to the real ``actual.json`` hash
                     and no sample is ``missing_human``.
10. 覆盖             the report's ``samples`` cover all four features × every
                     quality tier × every corpus sample id; a missing or
                     incomplete sample is refused (the request's feature/quality
                     lists alone are not enough).
11. 绑定             ``report.run_id == request.run_id`` and the report's
                     ``candidate_sha256`` matches the request's canonical
                     candidate, so a re-pinned request cannot ride an old report.
12. 后端             every frozen platform/arch/backend has its own eval report;
                     a missing backend refuses (one ``metal`` run never
                     authorizes Windows packages).
13. 桌面证据         the T28 ``verification/desktop/<device>/evidence.json`` binds
                     to the current frozen ``source_commit``, every frozen variant
                     reports ``ok: true`` and its frozen ``build_id``, and every
                     scenario is ``pass`` (``not-verified``/``fail`` refuse); a
                     stale evidence set fails.

The result document (``--json``) is a single object:

    {"gate": "pass" | "refused",
     "release_list": <packages, digests, scenario evidence, licenses, replacement
                      instructions> | null,
     "refusals": [{"category", "item", "reason"}, ...],
     "checks": {"packages": ..., "eval_run": ..., "human": ...,
                "fingerprints": ..., "desktop_evidence": ...}}

Exit code: 0 when the release list is authorized, 1 when it is refused.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "scripts"))
sys.path.insert(0, str(REPO_ROOT / "eval"))

# Reuse the T29 auditor's frozen-manifest validation rather than re-implement it,
# so the release gate can never disagree with the packager about a dropped
# variant or a hand-edited hash. The file is named with a hyphen, so a plain
# ``import`` cannot address it; load it under a valid module name and register it
# in ``sys.modules`` before exec so its dataclasses resolve their module.
def _load_audit_package():
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "audit_package", REPO_ROOT / "scripts" / "audit-package.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules["audit_package"] = module
    spec.loader.exec_module(module)
    return module


audit_package = _load_audit_package()  # noqa: E402

try:
    from corpus import FIXTURES  # noqa: E402
except Exception:  # noqa: BLE001 - corpus bridge loads build-fixtures; keep it lazy
    FIXTURES = None

EXIT_OK = 0
EXIT_REFUSED = 1

FEATURES = ("subtitle", "comic", "web", "pdf")
QUALITIES = ("fast", "standard", "refined")

# Controlled files whose content a release candidate pins under a dedicated
# digest. Editing any one of them changes the matching fingerprint and
# invalidates a previously written report. Paths are repo-relative.
# (corpus, policy, model files and the whole working tree have their own
# fingerprints; the model catalog is a tracked file covered by the working-tree
# fingerprint.)
CONTROLLED_FILES = {
    "prompt": ["crates/runtime/src/llm/prompt.rs"],
    "template": [
        "catalog/templates/hunyuan-mt-chatml.jinja",
        "catalog/templates/qwen3-chatml.jinja",
    ],
}

# A placeholder recorded when the candidate does not actually pin a digest.
UNAVAILABLE = {"unavailable", "", None, "0" * 64, "sha256:0" * 64}

REFUSAL_CATEGORIES = (
    "package_mismatch",
    "not_verified_backend",
    "model_weights_missing",
    "fingerprint_mismatch",
    "core_only",
    "diagnostic",
    "cloud_override",
    "missing_human",
    "missing_baseline",
    "review_required",
    "missing_item",
    "desktop_evidence",
    "corpus_gap",
)


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _canonical(obj) -> bytes:
    """Canonical JSON bytes (same algorithm as eval/run.py ``_canonical``)."""
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


def _hash_file(path: Path) -> str:
    return _sha256_bytes(path.read_bytes())


def _fingerprint_files(repo_root: Path, relpaths: list[str]) -> str:
    """Hash a set of repo-relative files into one digest.

    Each line is ``<relpath>\\0<sha256(content)>`` so a rename, a deletion and a
    content change all change the digest. Missing files are skipped by callers
    that already checked existence; this helper only combines what it is given.
    """
    parts = []
    for rel in sorted(relpaths):
        path = repo_root / rel
        if not path.is_file():
            continue
        parts.append(f"{rel}\0{_hash_file(path)}")
    return _sha256_bytes("\n".join(parts).encode("utf-8"))


def _git_tracked_files(repo_root: Path) -> list[str]:
    """List every git-tracked file under ``repo_root`` (relative paths)."""
    try:
        output = subprocess.run(
            ["git", "-C", str(repo_root), "ls-files", "-z"],
            capture_output=True,
            check=True,
            text=True,
        )
    except (OSError, subprocess.CalledProcessError):
        return []
    return [p for p in output.stdout.split("\0") if p]


def working_tree_fingerprint(repo_root: Path) -> str:
    """Fingerprint of the actual working tree (every git-tracked file).

    This is the master "实际工作树指纹": a candidate records it at run time and
    the gate recomputes it now, so any controlled-file edit (corpus, policy,
    prompt, template, model catalog, or source) changes it and invalidates an
    old report.
    """
    return _fingerprint_files(repo_root, _git_tracked_files(repo_root))


def corpus_fingerprint(repo_root: Path) -> str:
    """Reuse the T26 corpus fingerprint, or recompute it if the bridge fails."""
    if FIXTURES is not None:
        return FIXTURES.corpus_fingerprint(repo_root / "eval" / "corpus")
    lines = []
    corpus_root = repo_root / "eval" / "corpus"
    for feature in FEATURES:
        feature_dir = corpus_root / feature
        if not feature_dir.is_dir():
            continue
        for sample_dir in sorted(p for p in feature_dir.iterdir() if p.is_dir()):
            manifest = sample_dir / "manifest.json"
            if manifest.is_file():
                lines.append(f"{feature}/{sample_dir.name}/{_hash_file(manifest)}")
    return _sha256_bytes("\n".join(lines).encode("utf-8"))


def corpus_sample_ids(repo_root: Path) -> dict[str, set[str]]:
    """Expected corpus sample IDs per feature (full membership, T26 quota).

    A release run must cover the whole corpus: every manifest id at every
    quality tier. An empty mapping here means the corpus could not be read;
    ``check_coverage`` refuses instead of trusting the report's own membership.
    """
    if FIXTURES is not None:
        manifests, _errors = FIXTURES.collect_manifests(repo_root / "eval" / "corpus")
        return {f: {m["id"] for m in manifests.get(f, [])} for f in FEATURES}
    return {f: set() for f in FEATURES}


def _platform_key(platform: dict) -> str | None:
    """Map an eval report's ``platform`` to a frozen-manifest package key."""
    os_name = (platform or {}).get("os") or (platform or {}).get("platform")
    arch = (platform or {}).get("arch")
    if not os_name or not arch:
        return None
    os_name = {"macos": "darwin"}.get(os_name, os_name)
    arch = {"arm64": "aarch64", "amd64": "x86_64"}.get(arch, arch)
    return f"{os_name}-{arch}"


def controlled_fingerprint(repo_root: Path, name: str) -> str:
    """Hash one named group of controlled files."""
    return _fingerprint_files(repo_root, CONTROLLED_FILES[name])


def policy_fingerprint(repo_root: Path) -> str:
    """Raw-byte SHA-256 of the policy file (matches ``policy._sha256``)."""
    return _hash_file(repo_root / "eval" / "policy" / "v1.json")


# --------------------------------------------------------------------------
# Frozen package and package bytes
# --------------------------------------------------------------------------

def load_frozen_manifest(path: Path) -> dict:
    if not path.is_file():
        raise FileNotFoundError(path)
    return json.loads(path.read_text(encoding="utf-8-sig"))


def check_frozen_packages(
    frozen_path: Path, repo_root: Path
) -> tuple[dict | None, list[dict]]:
    """Validate the frozen manifest and require every platform to be frozen.

    Returns ``(manifest, refusals)``; ``manifest`` is ``None`` when the file is
    unreadable.
    """
    refusals: list[dict] = []
    try:
        manifest = load_frozen_manifest(frozen_path)
    except (OSError, json.JSONDecodeError) as error:
        return None, [
            {"category": "missing_item", "item": "frozen-packages", "reason": str(error)}
        ]

    failures = audit_package.validate_frozen_manifest(frozen_path, repo_root)
    for failure in failures:
        refusals.append(
            {"category": "package_mismatch", "item": "frozen-packages", "reason": failure}
        )

    packages = manifest.get("packages") if isinstance(manifest, dict) else None
    if not isinstance(packages, dict) or not packages:
        refusals.append(
            {"category": "missing_item", "item": "frozen-packages", "reason": "no packages object"}
        )
        return manifest, refusals

    frozen_artifacts: dict[str, str] = {}
    for platform, entry in packages.items():
        if not isinstance(entry, dict):
            continue
        if entry.get("status") != "frozen":
            refusals.append(
                {
                    "category": "not_verified_backend",
                    "item": platform,
                    "reason": "; ".join(entry.get("reasons", ["not frozen"])),
                }
            )
            continue
        variants = entry.get("variants") or {}
        for variant, record in variants.items():
            if isinstance(record, dict) and record.get("artifact_sha256"):
                sha = str(record["artifact_sha256"]).removeprefix("sha256:")
                frozen_artifacts[f"{platform}/{variant}"] = sha
    if not frozen_artifacts:
        refusals.append(
            {
                "category": "missing_item",
                "item": "frozen-packages",
                "reason": "no frozen artifact records found",
            }
        )
    return manifest, refusals


def check_packaging_evidence(packaging_evidence: Path, frozen_path: Path) -> list[dict]:
    """The frozen manifest the gate consumes must be the packaging evidence's copy.

    ``--packaging-evidence`` names the directory whose ``frozen-packages.json``
    is the authoritative freeze; a release gate that reads some other manifest
    (a hand-edited copy elsewhere) must refuse rather than trust it.
    """
    if not packaging_evidence.is_dir():
        return [
            {
                "category": "missing_item",
                "item": "packaging-evidence",
                "reason": f"{packaging_evidence} is missing",
            }
        ]
    expected = (packaging_evidence / "frozen-packages.json").resolve()
    actual = frozen_path.resolve()
    if expected != actual:
        return [
            {
                "category": "package_mismatch",
                "item": "packaging-evidence",
                "reason": f"frozen manifest {actual} is not {expected}",
            }
        ]
    return []


def check_package(
    package_paths: list[Path], frozen_path: Path, repo_root: Path
) -> list[dict]:
    """Cross-check each actual package's SHA against the frozen manifest."""
    refusals: list[dict] = []
    if not package_paths:
        return [
            {
                "category": "missing_item",
                "item": "package",
                "reason": "no --package given; the actual release bytes were not cross-checked",
            }
        ]
    try:
        manifest = load_frozen_manifest(frozen_path)
    except (OSError, json.JSONDecodeError) as error:
        return [
            {"category": "missing_item", "item": "frozen-packages", "reason": str(error)}
        ]
    packages = manifest.get("packages") if isinstance(manifest, dict) else {}
    recorded: dict[str, str] = {}
    for platform, entry in (packages or {}).items():
        if not isinstance(entry, dict):
            continue
        for variant, record in (entry.get("variants") or {}).items():
            if isinstance(record, dict) and record.get("artifact_sha256"):
                recorded[str(record["artifact_sha256"]).removeprefix("sha256:")] = (
                    f"{platform}/{variant}"
                )
    for package_path in package_paths:
        if not package_path.is_file():
            refusals.append(
                {
                    "category": "missing_item",
                    "item": str(package_path),
                    "reason": "package does not exist",
                }
            )
            continue
        sha = _hash_file(package_path)
        if sha not in recorded:
            refusals.append(
                {
                    "category": "package_mismatch",
                    "item": str(package_path),
                    "reason": f"hashes to {sha}, which is not a frozen artifact",
                }
            )
    return refusals


# --------------------------------------------------------------------------
# Eval run
# --------------------------------------------------------------------------

def load_eval_run(run_dir: Path) -> tuple[dict | None, dict | None, list[dict]]:
    """Load report.json and request.json; return (report, request, refusals)."""
    refusals: list[dict] = []
    if not run_dir.is_dir():
        return None, None, [
            {"category": "missing_item", "item": "eval-run", "reason": f"{run_dir} is missing"}
        ]
    report = None
    request = None
    try:
        report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        refusals.append(
            {"category": "missing_item", "item": "report.json", "reason": str(error)}
        )
    try:
        request = json.loads((run_dir / "request.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        refusals.append(
            {"category": "missing_item", "item": "request.json", "reason": str(error)}
        )
    return report, request, refusals


def check_eval_run(report: dict, request: dict) -> list[dict]:
    """Enforce purpose/suite/features/qualities/gate/variant on the run."""
    refusals: list[dict] = []
    purpose = request.get("purpose")
    if purpose != "release":
        refusals.append(
            {
                "category": "diagnostic" if purpose == "diagnostic" else "core_only",
                "item": "purpose",
                "reason": f"purpose={purpose!r}; a release list needs purpose=release",
            }
        )
    suite = report.get("suite", request.get("suite"))
    if suite != "full":
        refusals.append(
            {
                "category": "core_only",
                "item": "suite",
                "reason": f"suite={suite!r}; core-only runs cannot produce a release list",
            }
        )
    features = set(request.get("features") or [])
    if features != set(FEATURES):
        refusals.append(
            {
                "category": "core_only",
                "item": "features",
                "reason": f"features={sorted(features)}; release needs all four",
            }
        )
    qualities = set(request.get("qualities") or [])
    if qualities != set(QUALITIES):
        refusals.append(
            {
                "category": "missing_item",
                "item": "qualities",
                "reason": f"qualities={sorted(qualities)}; release needs all quality tiers",
            }
        )
    variants = request.get("variants") or ["end_to_end"]
    diagnostic = [v for v in variants if v != "end_to_end"]
    if diagnostic:
        refusals.append(
            {
                "category": "diagnostic",
                "item": "variants",
                "reason": f"diagnostic variants {diagnostic} block release",
            }
        )
    if report.get("status") != "complete":
        refusals.append(
            {
                "category": "missing_item",
                "item": "status",
                "reason": f"status={report.get('status')!r}; report must be complete",
            }
        )
    if report.get("gate") != "pass":
        gate = report.get("gate")
        if gate == "review_required":
            category = "review_required"
        elif gate == "fail":
            category = "missing_item"
        else:  # invalid, or any other terminal state
            category = "missing_item"
        refusals.append(
            {
                "category": category,
                "item": "gate",
                "reason": f"gate={gate!r}; a release list needs gate=pass",
            }
        )
    if report.get("exit_code") != 0:
        refusals.append(
            {
                "category": "missing_item",
                "item": "exit_code",
                "reason": f"exit_code={report.get('exit_code')!r}; release needs 0",
            }
        )
    # A release proves itself on the offline local backend. A cloud stand-in
    # (provider_profile_snapshot.local=false) or any network=allow run is a
    # diagnostic, never a release proof; report.provider_override/network are
    # the run's own declarations of that.
    if report.get("provider_override"):
        refusals.append(
            {
                "category": "cloud_override",
                "item": "provider_override",
                "reason": f"report declares a non-local provider override "
                f"{report['provider_override']!r}; release needs the local backend",
            }
        )
    if report.get("network") != "none":
        refusals.append(
            {
                "category": "cloud_override",
                "item": "network",
                "reason": f"network={report.get('network')!r}; release needs an offline "
                f"local run (network=none)",
            }
        )
    return refusals


def check_coverage(repo_root: Path, report: dict) -> list[dict]:
    """Require every feature × quality tier × corpus sample to be complete.

    The request's feature/quality lists are not enough: a report with a single
    sample must not authorize a release. Coverage is checked against the real
    report samples, not the request, so a run that only finished one sample (or
    silently dropped the rest) is refused. If the corpus bridge itself cannot be
    loaded, membership is unknowable and the gate refuses instead of trusting
    the report's own sample list.
    """
    refusals: list[dict] = []
    if FIXTURES is None:
        refusals.append(
            {
                "category": "missing_item",
                "item": "corpus_bridge",
                "reason": "corpus bridge (eval/tools/build-fixtures.py) unavailable; "
                "cannot verify corpus membership, so a report's own sample list "
                "cannot authorize release",
            }
        )
        return refusals
    samples = report.get("samples") or []
    if not samples:
        refusals.append(
            {
                "category": "missing_item",
                "item": "samples",
                "reason": "report has no samples; release coverage cannot be verified",
            }
        )
        return refusals

    expected_ids = corpus_sample_ids(repo_root)
    present: dict[tuple, str] = {}
    for sample in samples:
        feature = sample.get("feature")
        sample_id = sample.get("sample_id")
        quality = sample.get("quality")
        if feature in FEATURES and sample_id and quality:
            present[(feature, sample_id, quality)] = sample.get("status")

    for feature in FEATURES:
        ids = expected_ids.get(feature)
        if not ids:
            refusals.append(
                {
                    "category": "core_only",
                    "item": feature,
                    "reason": f"feature {feature!r} has no samples; release needs all four",
                }
            )
            continue
        for quality in QUALITIES:
            for sample_id in sorted(ids):
                status = present.get((feature, sample_id, quality))
                if status != "complete":
                    refusals.append(
                        {
                            "category": "missing_item",
                            "item": f"{feature}/{sample_id}/{quality}",
                            "reason": f"sample is {status!r}, not complete; a missing or "
                            f"incomplete sample blocks release",
                        }
                    )
    return refusals


def check_baseline(repo_root: Path, report: dict, request: dict) -> list[dict]:
    """Require a baseline that matches the current corpus/policy/backend."""
    refusals: list[dict] = []
    baseline_id = request.get("baseline_id") or report.get("baseline_id")
    if not baseline_id:
        return [
            {
                "category": "missing_baseline",
                "item": "baseline_id",
                "reason": "release requires a baseline_id (bootstrap must pass first)",
            }
        ]
    baseline_dir = repo_root / "eval" / "baselines" / baseline_id
    if not baseline_dir.is_dir():
        return [
            {
                "category": "missing_baseline",
                "item": baseline_id,
                "reason": f"baseline not found: {baseline_dir}",
            }
        ]
    try:
        baseline = json.loads((baseline_dir / "report.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return [
            {
                "category": "missing_baseline",
                "item": baseline_id,
                "reason": f"baseline report unreadable: {error}",
            }
        ]
    if baseline.get("gate") != "pass" or baseline.get("status") != "complete":
        refusals.append(
            {
                "category": "missing_baseline",
                "item": baseline_id,
                "reason": "baseline is not a complete pass-gated report",
            }
        )
    if baseline.get("corpus_sha256") != corpus_fingerprint(repo_root):
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "corpus",
                "reason": "baseline corpus does not match the current working tree",
            }
        )
    if baseline.get("policy_sha256") != policy_fingerprint(repo_root):
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "policy",
                "reason": "baseline policy does not match the current working tree",
            }
        )
    backend = (baseline.get("platform") or {}).get("backend")
    if backend != report.get("platform", {}).get("backend"):
        refusals.append(
            {
                "category": "missing_baseline",
                "item": "backend",
                "reason": f"baseline backend {backend!r} != run backend "
                f"{report.get('platform', {}).get('backend')!r}",
            }
        )
    return refusals


def check_human(run_dir: Path, report: dict) -> list[dict]:
    """Verify human records are bound to the real actual.json hashes."""
    refusals: list[dict] = []
    samples = report.get("samples") or []
    if not samples:
        return [
            {
                "category": "missing_human",
                "item": "samples",
                "reason": "report has no samples; human review cannot be bound",
            }
        ]
    counts = report.get("counts") or {}
    if counts.get("missing_human", 0):
        refusals.append(
            {
                "category": "missing_human",
                "item": "counts.missing_human",
                "reason": f"{counts['missing_human']} samples missing human review",
            }
        )
    human_path = run_dir / "human.jsonl"
    if not human_path.is_file():
        refusals.append(
            {
                "category": "missing_human",
                "item": "human.jsonl",
                "reason": "human record file is missing",
            }
        )
        return refusals
    records = []
    for line in human_path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            try:
                records.append(json.loads(line))
            except json.JSONDecodeError:
                refusals.append(
                    {"category": "missing_human", "item": "human.jsonl", "reason": "invalid JSON line"}
                )
                return refusals
    recorded_sha = (report.get("human") or {}).get("sha256")
    if recorded_sha and _sha256_bytes(human_path.read_bytes()) != recorded_sha:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "human.jsonl",
                "reason": "human.jsonl does not match the report's recorded human sha256",
            }
        )
    by_key: dict[tuple, set[str]] = {}
    for record in records:
        key = (record.get("feature"), record.get("sample_id"), record.get("quality"))
        by_key.setdefault(key, set()).add(record.get("actual_sha256"))
    for sample in samples:
        if sample.get("status") != "complete":
            continue
        key = (sample.get("feature"), sample.get("sample_id"), sample.get("quality"))
        actual_path = (
            run_dir / "samples" / sample["feature"] / sample["sample_id"]
            / sample["quality"] / "actual.json"
        )
        authoritative = _hash_file(actual_path) if actual_path.is_file() else None
        if authoritative is None:
            refusals.append(
                {
                    "category": "missing_human",
                    "item": f"{'/'.join(map(str, key))}",
                    "reason": "actual.json missing; human record cannot be bound",
                }
            )
            continue
        if authoritative not in by_key.get(key, set()):
            refusals.append(
                {
                    "category": "missing_human",
                    "item": f"{'/'.join(map(str, key))}",
                    "reason": "no human record bound to this actual.json hash",
                }
            )
        rubric = sample.get("metrics", {}).get("rubric") or {}
        if rubric.get("missing_human"):
            refusals.append(
                {
                    "category": "missing_human",
                    "item": f"{'/'.join(map(str, key))}",
                    "reason": "rubric reports missing_human",
                }
            )
    return refusals


# --------------------------------------------------------------------------
# Controlled fingerprints
# --------------------------------------------------------------------------

def check_fingerprints(repo_root: Path, report: dict, request: dict) -> tuple[list[dict], dict]:
    """Recompute every controlled fingerprint and compare to the recorded run."""
    refusals: list[dict] = []
    computed: dict[str, str] = {
        "corpus": corpus_fingerprint(repo_root),
        "policy": policy_fingerprint(repo_root),
        "working_tree": working_tree_fingerprint(repo_root),
    }
    for name in CONTROLLED_FILES:
        computed[name] = controlled_fingerprint(repo_root, name)

    recorded_corpus = report.get("corpus_sha256")
    if not recorded_corpus or recorded_corpus in UNAVAILABLE:
        refusals.append(
            {
                "category": "missing_item",
                "item": "corpus",
                "reason": "report did not record corpus_sha256",
            }
        )
    elif recorded_corpus != computed["corpus"]:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "corpus",
                "reason": f"report corpus {recorded_corpus[:16]}… != working tree "
                f"{computed['corpus'][:16]}…",
            }
        )
    recorded_policy = report.get("policy_sha256")
    if not recorded_policy or recorded_policy in UNAVAILABLE:
        refusals.append(
            {
                "category": "missing_item",
                "item": "policy",
                "reason": "report did not record policy_sha256",
            }
        )
    elif recorded_policy != computed["policy"]:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "policy",
                "reason": f"report policy {recorded_policy[:16]}… != working tree "
                f"{computed['policy'][:16]}…",
            }
        )

    # The request's own policy digest must be present and equal the actual
    # policy file; a request that never pinned it (or pinned a stale one) cannot
    # release.
    request_policy_sha = (request.get("policy") or {}).get("sha256")
    if not request_policy_sha or request_policy_sha in UNAVAILABLE:
        refusals.append(
            {
                "category": "missing_item",
                "item": "request.policy.sha256",
                "reason": "request did not pin policy.sha256",
            }
        )
    elif str(request_policy_sha).removeprefix("sha256:") != computed["policy"]:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "request.policy.sha256",
                "reason": f"request policy {str(request_policy_sha)[:16]}… != working tree "
                f"{computed['policy'][:16]}…",
            }
        )

    candidate = request.get("candidate") or {}

    # Report/request binding: an old report cannot authorize a re-pinned request.
    # run_id and the canonical candidate digest must agree, so swapping the
    # request's controlled fingerprints (or its run_id) invalidates the report.
    if report.get("run_id") != request.get("run_id"):
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "run_id",
                "reason": f"report run_id {report.get('run_id')!r} != request run_id "
                f"{request.get('run_id')!r}",
            }
        )
    recorded_candidate = report.get("candidate_sha256")
    expected_candidate = _sha256_bytes(_canonical(candidate))
    if not recorded_candidate or recorded_candidate in UNAVAILABLE:
        refusals.append(
            {
                "category": "missing_item",
                "item": "candidate_sha256",
                "reason": "report did not record candidate_sha256",
            }
        )
    elif recorded_candidate != expected_candidate:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "candidate_sha256",
                "reason": "report candidate digest != request candidate; the request was "
                "re-pinned over an old report",
            }
        )

    # Working tree: a null/absent fingerprint means the run never pinned the
    # actual content, so the gate cannot trust it.
    recorded_tree = candidate.get("working_tree_sha256")
    if not recorded_tree or recorded_tree in UNAVAILABLE:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "working_tree",
                "reason": "candidate did not pin working_tree_sha256",
            }
        )
    elif recorded_tree != computed["working_tree"]:
        refusals.append(
            {
                "category": "fingerprint_mismatch",
                "item": "working_tree",
                "reason": f"candidate working tree {recorded_tree[:16]}… != actual "
                f"{computed['working_tree'][:16]}…; a controlled file changed",
            }
        )

    # Model files: the digest list must be non-empty and each file present with
    # a matching hash. Real weights are never committed, so their absence here
    # is a refusal, not a silent skip.
    model_files = candidate.get("model_files") or []
    if not model_files:
        refusals.append(
            {
                "category": "model_weights_missing",
                "item": "model_files",
                "reason": "candidate carries no model_files; real weights are absent",
            }
        )
    else:
        for entry in model_files:
            if not isinstance(entry, dict):
                continue
            path = repo_root / entry.get("path", "")
            if not path.is_file():
                refusals.append(
                    {
                        "category": "model_weights_missing",
                        "item": entry.get("path", "?"),
                        "reason": "model file is not present on disk",
                    }
                )
            elif _hash_file(path) != str(entry.get("sha256", "")).removeprefix("sha256:"):
                refusals.append(
                    {
                        "category": "fingerprint_mismatch",
                        "item": entry.get("path", "?"),
                        "reason": "model file hash does not match the recorded digest",
                    }
                )

    for name in ("prompt", "template"):
        recorded = candidate.get(
            "prompt_sha256" if name == "prompt" else "chat_template_sha256"
        )
        if not recorded or recorded in UNAVAILABLE:
            refusals.append(
                {
                    "category": "missing_item",
                    "item": name,
                    "reason": f"candidate did not pin {name} digest",
                }
            )
        elif recorded != computed[name]:
            refusals.append(
                {
                    "category": "fingerprint_mismatch",
                    "item": name,
                    "reason": f"candidate {name} {recorded[:16]}… != working tree "
                    f"{computed[name][:16]}…",
                }
            )

    # Corpus gaps: pending recordings / review / operator signoff are NOT
    # VERIFIED human-golden items; they block a release.
    refusals.extend(check_corpus_gaps(repo_root))
    return refusals, computed


def check_corpus_gaps(repo_root: Path) -> list[dict]:
    """Return a refusal when the corpus still carries NOT VERIFIED human gaps."""
    refusals: list[dict] = []
    rights_root = repo_root / "eval" / "rights"
    try:
        licenses = json.loads((rights_root / "licenses.json").read_text(encoding="utf-8"))
        if licenses.get("operator_signoff") != "signed" and licenses.get("operator_gap"):
            refusals.append(
                {
                    "category": "corpus_gap",
                    "item": "operator_signoff",
                    "reason": licenses["operator_gap"],
                }
            )
    except (OSError, json.JSONDecodeError):
        pass
    try:
        recordings = json.loads(
            (rights_root / "recordings.json").read_text(encoding="utf-8")
        )
        pending = [
            r["sample_id"]
            for r in recordings.get("recordings", [])
            if r.get("status") == "pending_contribution"
        ]
        if pending:
            refusals.append(
                {
                    "category": "corpus_gap",
                    "item": "recordings",
                    "reason": f"human recordings pending contribution: {', '.join(pending)}",
                }
            )
    except (OSError, json.JSONDecodeError):
        pass
    return refusals


# --------------------------------------------------------------------------
# Desktop (T28) evidence
# --------------------------------------------------------------------------

# ``tools/driver/src/scenarios/desktop.rs`` always emits the full D01-D18
# matrix; a shorter one is not a release matrix.
DESKTOP_SCENARIOS = tuple(f"D{index:02d}" for index in range(1, 19))


def check_desktop_evidence(evidence_dir: Path, manifest: dict) -> list[dict]:
    """Bind the T28 frozen-package evidence to the current freeze.

    The release evidence is ``verification/desktop/<device>/evidence.json`` (the
    T21-T23 ``e2e/`` suites are UI smoke, not release evidence). Each set must be
    bound to the frozen manifest's ``source_commit``, every frozen variant must
    report ``ok: true`` and carry the frozen ``build_id``, and every scenario must
    be ``pass``: a missing or empty matrix, a scenario absent from D01-D18,
    ``not-verified``, ``fail`` or any other status is a refusal. A release never
    substitutes a driver/terminal run for a real device.
    """
    refusals: list[dict] = []
    device_evidences = sorted(evidence_dir.glob("*/evidence.json"))
    if not device_evidences:
        return [
            {
                "category": "desktop_evidence",
                "item": "evidence.json",
                "reason": f"no T28 <device>/evidence.json found under {evidence_dir}",
            }
        ]
    manifest_commit = (manifest or {}).get("source_commit")
    frozen_variants: dict[str, dict] = {}
    for platform, entry in (manifest.get("packages") or {}).items():
        if not isinstance(entry, dict) or entry.get("status") != "frozen":
            continue
        for variant, record in (entry.get("variants") or {}).items():
            if isinstance(record, dict):
                frozen_variants[f"{platform}/{variant}"] = record

    for evidence_path in device_evidences:
        try:
            evidence = json.loads(evidence_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as error:
            refusals.append(
                {
                    "category": "desktop_evidence",
                    "item": evidence_path.name,
                    "reason": f"unreadable: {error}",
                }
            )
            continue
        evidence_commit = (evidence.get("frozen_packages") or {}).get("source_commit")
        if not evidence_commit:
            refusals.append(
                {
                    "category": "desktop_evidence",
                    "item": evidence_path.name,
                    "reason": "evidence is not bound to a frozen source_commit",
                }
            )
        elif manifest_commit and evidence_commit != manifest_commit:
            refusals.append(
                {
                    "category": "desktop_evidence",
                    "item": evidence_path.name,
                    "reason": f"stale evidence bound to {evidence_commit!r}, current "
                    f"freeze is {manifest_commit!r}",
                }
            )

        packages = evidence.get("packages") or {}
        for key, expected in frozen_variants.items():
            platform, variant = key.split("/", 1)
            entry = packages.get(platform) or {}
            if entry.get("status") != "frozen":
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": "frozen platform is missing from T28 evidence",
                    }
                )
                continue
            record = (entry.get("variants") or {}).get(variant)
            if not isinstance(record, dict):
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": "frozen variant is missing from T28 evidence",
                    }
                )
                continue
            if record.get("ok") is not True:
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": f"ok={record.get('ok')!r}; a frozen variant must verify",
                    }
                )
            build_id = record.get("build_id")
            expected_build_id = expected.get("build_id")
            if not build_id:
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": "evidence variant has no build_id; it cannot be "
                        "bound to a concrete frozen build",
                    }
                )
            elif not expected_build_id:
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": "frozen variant has no build_id; evidence cannot "
                        "be bound to it",
                    }
                )
            elif build_id != expected_build_id:
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": key,
                        "reason": f"evidence build_id {build_id!r} != frozen "
                        f"{expected_build_id!r}",
                    }
                )

        scenarios = evidence.get("scenarios")
        if not isinstance(scenarios, dict):
            scenarios = {}
        matrix = {
            # ``_meta`` is the matrix's own metadata row, not a scenario.
            name: cell
            for name, cell in scenarios.items()
            if not name.startswith("_")
        }
        if not matrix:
            refusals.append(
                {
                    "category": "desktop_evidence",
                    "item": f"{evidence_path.parent.name}/scenarios",
                    "reason": "evidence has no scenario matrix; release needs the "
                    "D01-D18 device results, not an empty set",
                }
            )
            continue
        missing = [name for name in DESKTOP_SCENARIOS if name not in matrix]
        if missing:
            refusals.append(
                {
                    "category": "desktop_evidence",
                    "item": f"{evidence_path.parent.name}/scenarios",
                    "reason": f"scenario matrix is incomplete; missing "
                    f"{', '.join(missing)}",
                }
            )
        for name, cell in matrix.items():
            status = cell.get("status") if isinstance(cell, dict) else None
            if status != "pass":
                reason = (
                    cell.get("reason")
                    if isinstance(cell, dict) and cell.get("reason")
                    else "no pass evidence"
                )
                refusals.append(
                    {
                        "category": "desktop_evidence",
                        "item": f"scenario {name}",
                        "reason": f"{name} is {status!r} ({reason}); release needs "
                        f"real device evidence, not a driver/terminal run",
                    }
                )
    return refusals


# --------------------------------------------------------------------------
# Release list and decision
# --------------------------------------------------------------------------

def check_backend_coverage(manifest: dict, reports: list[dict]) -> list[dict]:
    """Require an eval report for every frozen platform/arch/backend.

    One ``metal`` run must not authorize a release list that contains Windows
    packages: a release ships every frozen platform, so each one needs its own
    eval evidence.
    """
    refusals: list[dict] = []
    if not manifest:
        return refusals
    frozen_platforms = {
        platform
        for platform, entry in (manifest.get("packages") or {}).items()
        if isinstance(entry, dict) and entry.get("status") == "frozen"
    }
    covered = {key for r in reports if (key := _platform_key(r.get("platform")))}
    for platform in sorted(frozen_platforms):
        if platform not in covered:
            refusals.append(
                {
                    "category": "not_verified_backend",
                    "item": platform,
                    "reason": "no eval report covers this frozen platform/arch/backend",
                }
            )
    return refusals


def build_release_list(
    manifest: dict, reports: list[dict], computed: dict, package_paths: list[Path]
) -> dict:
    """Assemble the authorized release list. Only called on a full pass."""
    packages = []
    for platform, entry in (manifest.get("packages") or {}).items():
        if not isinstance(entry, dict) or entry.get("status") != "frozen":
            continue
        for variant, record in (entry.get("variants") or {}).items():
            packages.append(
                {
                    "platform": platform,
                    "variant": variant,
                    "build_id": record.get("build_id"),
                    "artifact": record.get("artifact"),
                    "artifact_sha256": record.get("artifact_sha256"),
                    "install_path": record.get("install_path"),
                    "data_root": record.get("data_root"),
                }
            )
    licenses = ["CC0-1.0 (corpus original material, see eval/rights/licenses.json)"]
    try:
        catalog = json.loads(
            (REPO_ROOT / "catalog" / "models.json").read_text(encoding="utf-8")
        )
        for model in catalog:
            licenses.append(f"{model['id']}: {model.get('license', '?')}")
    except (OSError, json.JSONDecodeError):
        pass
    return {
        "schema_version": 1,
        "run_id": [r.get("run_id") for r in reports],
        "baseline_id": [r.get("baseline_id") for r in reports],
        "platform": [r.get("platform") for r in reports],
        "packages": packages,
        "package_files": [str(p) for p in package_paths],
        "corpus_sha256": computed["corpus"],
        "policy_sha256": computed["policy"],
        "working_tree_sha256": computed["working_tree"],
        "scenario_evidence": "verification/desktop/*/evidence.json",
        "licenses": licenses,
        "replacement_instructions": "docs/release-notes.md §本地手动替换",
    }


def gate(
    *,
    frozen_path: Path,
    package_paths: list[Path],
    eval_runs: list[Path],
    desktop_evidence: Path,
    packaging_evidence: Path | None = None,
    repo_root: Path | None = None,
) -> dict:
    """Run the full gate and return the decision document."""
    refusals: list[dict] = []
    checks: dict = {}
    repo_root = repo_root or REPO_ROOT

    if packaging_evidence is not None:
        refusals.extend(check_packaging_evidence(packaging_evidence, frozen_path))
    checks["packaging_evidence"] = {
        "ok": packaging_evidence is None
        or not any(r["category"] == "package_mismatch" for r in refusals),
    }

    manifest, package_refusals = check_frozen_packages(frozen_path, repo_root)
    refusals.extend(package_refusals)
    checks["packages"] = {
        "ok": not package_refusals,
        "refusals": package_refusals,
    }

    if manifest is not None:
        refusals.extend(check_package(package_paths, frozen_path, repo_root))
    checks["package"] = {
        "ok": not any(r["category"] == "package_mismatch" for r in refusals),
    }

    if not eval_runs:
        refusals.append(
            {
                "category": "missing_item",
                "item": "eval-run",
                "reason": "no --eval-run given; no eval evidence to gate",
            }
        )

    reports: list[dict] = []
    computed: dict = {}
    fp_refusals: list[dict] = []
    for eval_run in eval_runs:
        report, request, run_refusals = load_eval_run(eval_run)
        refusals.extend(run_refusals)
        if report is not None and request is not None:
            reports.append(report)
            run_check = check_eval_run(report, request)
            refusals.extend(run_check)
            refusals.extend(check_baseline(repo_root, report, request))
            refusals.extend(check_human(eval_run, report))
            refusals.extend(check_coverage(repo_root, report))
            run_fp_refusals, computed = check_fingerprints(repo_root, report, request)
            fp_refusals.extend(run_fp_refusals)
            refusals.extend(run_fp_refusals)
    checks["eval_run"] = {"ok": bool(reports)}
    checks["fingerprints"] = {
        "ok": bool(reports) and not fp_refusals,
        "computed": computed,
        "refusals": fp_refusals,
    }

    if manifest is not None:
        refusals.extend(check_backend_coverage(manifest, reports))
        desktop_refusals = check_desktop_evidence(desktop_evidence, manifest)
        refusals.extend(desktop_refusals)
        checks["desktop_evidence"] = {
            "ok": not desktop_refusals,
            "refusals": desktop_refusals,
        }

    # Deduplicate identical refusals while preserving order.
    seen = set()
    unique_refusals = []
    for refusal in refusals:
        key = (refusal.get("category"), refusal.get("item"), refusal.get("reason"))
        if key not in seen:
            seen.add(key)
            unique_refusals.append(refusal)

    if unique_refusals:
        return {
            "gate": "refused",
            "release_list": None,
            "refusals": unique_refusals,
            "checks": checks,
        }

    release_list = build_release_list(manifest, reports, computed, package_paths)
    return {
        "gate": "pass",
        "release_list": release_list,
        "refusals": [],
        "checks": checks,
    }


# --------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------

def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--frozen-packages",
        type=Path,
        required=True,
        help="verification/packaging/frozen-packages.json",
    )
    parser.add_argument(
        "--package",
        type=Path,
        action="append",
        default=[],
        help="frozen artifact whose bytes/SHA are cross-checked (repeatable)",
    )
    parser.add_argument(
        "--eval-run",
        type=Path,
        action="append",
        default=[],
        help="eval/eval-runs/<run_id>, one per frozen platform/backend (repeatable)",
    )
    parser.add_argument(
        "--desktop-evidence", type=Path, required=True, help="verification/desktop"
    )
    parser.add_argument(
        "--packaging-evidence",
        type=Path,
        required=True,
        help="verification/packaging (the frozen manifest's home)",
    )
    parser.add_argument("--json", action="store_true", help="emit the decision as JSON")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    decision = gate(
        frozen_path=args.frozen_packages,
        package_paths=args.package,
        eval_runs=args.eval_run,
        desktop_evidence=args.desktop_evidence,
        packaging_evidence=args.packaging_evidence,
    )
    if args.json:
        print(json.dumps(decision, ensure_ascii=False, indent=2))
    else:
        if decision["gate"] == "pass":
            print("RELEASE AUTHORIZED")
            print(json.dumps(decision["release_list"], ensure_ascii=False, indent=2))
        else:
            print("RELEASE REFUSED")
            for refusal in decision["refusals"]:
                print(f"- [{refusal['category']}] {refusal['item']}: {refusal['reason']}")
    return EXIT_OK if decision["gate"] == "pass" else EXIT_REFUSED


if __name__ == "__main__":
    sys.exit(main())
