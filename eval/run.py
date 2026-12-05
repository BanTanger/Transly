#!/usr/bin/env python3
"""Eval run orchestration (T27): run / finalize / baseline.

Implements docs/design/17-eval.md §运行请求、adapter 与退出码. Exit codes:
    0  pass (finalize) / baseline accepted
    1  E_GATE_FAILED
    2  E_INPUT
    3  E_EXECUTION
    4  E_REVIEW_REQUIRED
    5  E_BASELINE_MISMATCH
    130 E_CANCELLED

``run`` executes the adapters and automatic metrics; ``finalize`` binds the
human records and recomputes the gate without re-running inference; ``baseline``
promotes a completed, pass-gated report. Human records are never substituted by
a model score.
"""

from __future__ import annotations

import hashlib
import json
import re
import signal
import sys
from pathlib import Path

EVAL_ROOT = Path(__file__).resolve().parent
REPO_ROOT = EVAL_ROOT.parent
for path in (str(EVAL_ROOT), str(REPO_ROOT / "engine")):
    if path not in sys.path:
        sys.path.insert(0, path)

from corpus import FIXTURES, EVAL_ROOT as _EVAL_ROOT  # noqa: E402
from policy import PolicyError, load_policy  # noqa: E402
from adapters import (  # noqa: E402
    ADAPTERS,
    EXIT_BASELINE_MISMATCH,
    EXIT_CANCELLED,
    EXIT_EXECUTION,
    EXIT_GATE_FAILED,
    EXIT_INPUT,
    EXIT_OK,
    EXIT_REVIEW_REQUIRED,
    EvalError,
    block_network,
    unblock_network,
)
from metrics import compute_sample_metrics, evaluate_gate  # noqa: E402

CORPUS_ROOT = EVAL_ROOT / "corpus"
RUNS_ROOT = EVAL_ROOT / "eval-runs"
BASELINES_ROOT = EVAL_ROOT / "baselines"

FEATURES = ("subtitle", "comic", "web", "pdf")
PURPOSES = ("diagnostic", "release", "bootstrap")
QUALITIES = ("fast", "standard", "refined")
SUITES = ("core", "full")
NETWORK_MODES = ("none", "allow")
VARIANT_NAMES = ("end_to_end", "gold_text", "gold_translation")

# The inference backend this eval host reports. A release baseline must not mix
# backends (#17 §流程: report per backend, never blend them into one baseline).
PLATFORM_BACKEND = "metal"

BANNED_REVIEWER = re.compile(
    r"(?i)\b(tts|synthetic|model|judge|llm|gpt|claude|qwen|gemma|deepseek|machine|auto)\b"
)


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _canonical(obj) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


# --------------------------------------------------------------------------
# Request validation
# --------------------------------------------------------------------------

REQUIRED_REQUEST_FIELDS = (
    "version",
    "run_id",
    "purpose",
    "suite",
    "features",
    "qualities",
    "policy",
    "candidate",
    "runtime",
)


def validate_request(request: dict) -> list[str]:
    errors: list[str] = []
    if request.get("version") != 1:
        errors.append("request.version must be 1")
    run_id = request.get("run_id")
    if not isinstance(run_id, str) or not re.fullmatch(r"[a-z0-9-]+", run_id):
        errors.append("request.run_id must match [a-z0-9-]+")
    if request.get("purpose") not in PURPOSES:
        errors.append(f"request.purpose must be one of {PURPOSES}")
    if request.get("suite") not in SUITES:
        errors.append(f"request.suite must be one of {SUITES}")
    features = request.get("features")
    if not isinstance(features, list) or not features:
        errors.append("request.features must be a non-empty list")
    else:
        unknown = [f for f in features if f not in FEATURES]
        if unknown:
            errors.append(f"unknown features: {unknown}")
        if request.get("purpose") in ("release", "bootstrap") and set(features) != set(FEATURES):
            errors.append("release/bootstrap must select all four features")
    qualities = request.get("qualities")
    if not isinstance(qualities, list) or not qualities:
        errors.append("request.qualities must be a non-empty list")
    else:
        unknown = [q for q in qualities if q not in QUALITIES]
        if unknown:
            errors.append(f"unknown qualities: {unknown}")
    policy = request.get("policy")
    if not isinstance(policy, dict) or not isinstance(policy.get("path"), str):
        errors.append("request.policy.path is required")
    candidate = request.get("candidate")
    if not isinstance(candidate, dict):
        errors.append("request.candidate must be an object")
    runtime = request.get("runtime")
    if not isinstance(runtime, dict):
        errors.append("request.runtime must be an object")
    else:
        network = runtime.get("network")
        if network not in NETWORK_MODES:
            errors.append(f"request.runtime.network must be one of {NETWORK_MODES}")
    if isinstance(candidate, dict) and isinstance(runtime, dict):
        provider = candidate.get("provider_profile_snapshot") or {}
        local = provider.get("local", True)
        test_override = bool(provider.get("test_override", False))
        network = runtime.get("network")
        if network == "allow" and (local or not test_override):
            errors.append(
                "request.runtime.network=allow requires the declared cloud stand-in "
                "(provider_profile_snapshot.local=false, test_override=true)"
            )
        if network == "none" and not local:
            errors.append(
                "request.runtime.network=none is an offline local run; a cloud stand-in "
                "must declare network=allow"
            )
    # Variants: diagnostic gold injections are fault-location only; a release
    # request must never carry them (design line 343: diagnostic variants block
    # release).
    variants = request.get("variants")
    if variants is not None:
        if not isinstance(variants, list) or not variants:
            errors.append("request.variants must be a non-empty list")
        else:
            unknown = [v for v in variants if v not in VARIANT_NAMES]
            if unknown:
                errors.append(f"unknown variants: {unknown}")
            diagnostic = [v for v in variants if v != "end_to_end"]
            if request.get("purpose") == "release" and diagnostic:
                errors.append(
                    "release must not carry diagnostic variants (gold_text/gold_translation)"
                )
    # release/bootstrap run the full corpus at every quality tier.
    if request.get("purpose") == "release":
        if request.get("samples"):
            errors.append("release must run the whole suite; a samples filter is invalid")
        if set(request.get("qualities", [])) != set(QUALITIES):
            errors.append("release must select all quality tiers")
    elif request.get("purpose") == "bootstrap":
        if set(request.get("qualities", [])) != set(QUALITIES):
            errors.append("bootstrap must select all quality tiers")
    return errors


def load_request(path: Path) -> dict:
    if not path.is_file():
        raise SystemExit(_fail(EXIT_INPUT, f"request file missing: {path}"))
    try:
        request = json.loads(path.read_text(encoding="utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise SystemExit(_fail(EXIT_INPUT, f"request not valid UTF-8 JSON: {error}"))
    errors = validate_request(request)
    if errors:
        raise SystemExit(_fail(EXIT_INPUT, "request invalid: " + "; ".join(errors)))
    return request


def _policy_path(request: dict) -> Path:
    raw = request["policy"]["path"]
    path = Path(raw)
    if not path.is_absolute():
        path = REPO_ROOT / path
    return path


def load_policy_for(request: dict) -> dict:
    path = _policy_path(request)
    try:
        policy = load_policy(path)
    except PolicyError as error:
        raise SystemExit(_fail(EXIT_INPUT, f"policy invalid: {error}")) from error
    expected = request["policy"].get("sha256")
    if expected and policy["_sha256"] != expected:
        raise SystemExit(
            _fail(EXIT_INPUT, f"policy sha256 mismatch: expected {expected}")
        )
    return policy


# --------------------------------------------------------------------------
# Sample resolution
# --------------------------------------------------------------------------

def resolve_manifests(request: dict) -> tuple[dict[str, list[dict]], list[str]]:
    """Resolve the selected manifests; return (selected, unknown_sample_ids)."""

    manifests, errors = FIXTURES.collect_manifests(CORPUS_ROOT)
    if errors:
        raise SystemExit(_fail(EXIT_INPUT, "corpus invalid: " + "; ".join(errors)))
    selected: dict[str, list[dict]] = {}
    for feature in request["features"]:
        for manifest in manifests.get(feature, []):
            if request["suite"] == "core" and "core" not in manifest.get("suite", []):
                continue
            selected.setdefault(feature, []).append(manifest)
    unknown: list[str] = []
    samples_filter = request.get("samples") or []
    if samples_filter:
        wanted = set(samples_filter)
        all_ids = {m["id"] for items in selected.values() for m in items}
        unknown = sorted(wanted - all_ids)
        selected = {
            feature: [m for m in items if m["id"] in wanted]
            for feature, items in selected.items()
        }
        selected = {f: m for f, m in selected.items() if m}
    return selected, unknown


# --------------------------------------------------------------------------
# Run
# --------------------------------------------------------------------------

def run(request_path: Path) -> int:
    request = load_request(request_path)
    policy = load_policy_for(request)
    _install_signal_handlers()
    run_dir = RUNS_ROOT / request["run_id"]
    if run_dir.exists():
        return _fail(EXIT_INPUT, f"run dir already exists: {run_dir}")

    corpus_errors, _gaps, _manifests = FIXTURES.validate_corpus(CORPUS_ROOT)
    if corpus_errors:
        return _fail(EXIT_INPUT, "corpus invalid: " + "; ".join(corpus_errors[:5]))

    selected, unknown = resolve_manifests(request)
    if unknown:
        return _fail(
            EXIT_EXECUTION,
            "sample filter references unknown sample ids: " + ", ".join(unknown),
        )
    if not selected:
        return _fail(EXIT_EXECUTION, "sample filter matched no samples")

    # Baseline loading and compatibility for a release run (bogus id → mismatch).
    baseline_report = _load_baseline_for(request, policy)
    if isinstance(baseline_report, int):
        return baseline_report

    # An offline run proves itself by blocking any socket attempt; a cloud
    # stand-in declares network=allow and must be able to reach the network.
    offline = request["runtime"].get("network") == "none"
    if offline:
        block_network()
    try:
        exit_code = _run_selected(
            request, policy, selected, run_dir, baseline_report
        )
    finally:
        if offline:
            unblock_network()
    return exit_code


def _load_baseline_for(request: dict, policy: dict) -> dict | None | int:
    """Load and compatibility-check the baseline for a release run.

    Returns the baseline report dict, or an exit code when it is missing or
    incompatible. Diagnostic/bootstrap runs (no baseline_id) return ``None``.
    """

    baseline_id = request.get("baseline_id")
    if request.get("purpose") != "release":
        return None
    if not baseline_id:
        return _fail(EXIT_BASELINE_MISMATCH, "release requires a baseline_id")
    baseline_dir = BASELINES_ROOT / baseline_id
    if not baseline_dir.is_dir():
        return _fail(
            EXIT_BASELINE_MISMATCH,
            f"baseline not found: {baseline_id}",
        )
    try:
        baseline_report = json.loads(
            (baseline_dir / "report.json").read_text(encoding="utf-8")
        )
    except (OSError, json.JSONDecodeError) as error:
        return _fail(EXIT_BASELINE_MISMATCH, f"baseline report unreadable: {error}")
    if baseline_report.get("policy_sha256") != policy["_sha256"]:
        return _fail(EXIT_BASELINE_MISMATCH, "baseline policy is incompatible")
    if baseline_report.get("corpus_sha256") != FIXTURES.corpus_fingerprint(CORPUS_ROOT):
        return _fail(EXIT_BASELINE_MISMATCH, "baseline corpus is incompatible")
    if baseline_report.get("metric_versions") != _metric_versions(request):
        return _fail(EXIT_BASELINE_MISMATCH, "baseline metric口径 is incompatible")
    if baseline_report.get("platform", {}).get("backend") != PLATFORM_BACKEND:
        return _fail(EXIT_BASELINE_MISMATCH, "baseline backend is incompatible")
    return baseline_report


_CANCELLED = False


def _install_signal_handlers() -> None:
    def _handle(signum, frame):  # noqa: ARG001 - signal signature
        global _CANCELLED
        _CANCELLED = True

    try:
        signal.signal(signal.SIGINT, _handle)
    except (ValueError, OSError):
        pass  # not installable outside the main thread


def _run_selected(
    request: dict,
    policy: dict,
    selected: dict[str, list[dict]],
    run_dir: Path,
    baseline_report: dict | None,
) -> int:
    run_dir.mkdir(parents=True, exist_ok=False)
    (run_dir / "request.json").write_text(
        json.dumps(request, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    samples: list[dict] = []
    errors: list[dict] = []
    execution_failed = False
    input_error = False
    cancelled = False

    variants = request.get("variants") or ["end_to_end"]
    for feature, manifests in selected.items():
        adapter = ADAPTERS[feature]
        for manifest in manifests:
            for variant in variants:
                for quality in request["qualities"]:
                    if _CANCELLED:
                        cancelled = True
                        break
                    sample_key = f"{feature}/{manifest['id']}/{quality}"
                    work_dir = run_dir / "samples" / feature / manifest["id"] / quality
                    work_dir.mkdir(parents=True, exist_ok=True)
                    try:
                        prepared = adapter.prepare(manifest, work_dir)
                        if variant in ("gold_text", "gold_translation"):
                            prepared["injected_segments"] = _inject_gold(
                                manifest, variant, work_dir
                            )
                            prepared["glossary_terms"] = _inject_glossary(
                                manifest, work_dir
                            )
                        execution = adapter.execute(
                            prepared, request["candidate"], quality, variant, work_dir
                        )
                        actual = adapter.project(execution, work_dir)
                    except EvalError as error:
                        if error.exit_code == EXIT_CANCELLED:
                            cancelled = True
                            break
                        if error.exit_code == EXIT_EXECUTION:
                            execution_failed = True
                        if error.exit_code == EXIT_INPUT:
                            input_error = True
                        errors.append(
                            {
                                "sample": sample_key,
                                "code": error.exit_code,
                                "reason": error.reason,
                            }
                        )
                        samples.append(
                            {
                                "feature": feature,
                                "sample_id": manifest["id"],
                                "quality": quality,
                                "language": manifest["source_language"],
                                "tags": manifest.get("tags", []),
                                "required_metrics": manifest.get("required_metrics", []),
                                "status": "incomplete",
                                "error": error.reason,
                                "metrics": {},
                                "routes": [],
                            }
                        )
                        continue
                    except Exception as error:  # noqa: BLE001 - adapter crash
                        execution_failed = True
                        errors.append(
                            {
                                "sample": sample_key,
                                "code": EXIT_EXECUTION,
                                "reason": f"adapter crashed: {type(error).__name__}: {error}",
                            }
                        )
                        samples.append(
                            {
                                "feature": feature,
                                "sample_id": manifest["id"],
                                "quality": quality,
                                "language": manifest["source_language"],
                                "tags": manifest.get("tags", []),
                                "required_metrics": manifest.get("required_metrics", []),
                                "status": "incomplete",
                                "error": str(error),
                                "metrics": {},
                                "routes": [],
                            }
                        )
                        continue

                    actual_path = work_dir / "actual.json"
                    actual_path.write_text(
                        json.dumps(actual, ensure_ascii=False, indent=2) + "\n",
                        encoding="utf-8",
                    )
                    golden = _load_golden(manifest, work_dir)
                    metrics = compute_sample_metrics(
                        manifest,
                        actual,
                        golden["content"],
                        golden["layout"],
                        policy,
                        work_dir,
                    )
                    samples.append(
                        {
                            "feature": feature,
                            "sample_id": manifest["id"],
                            "quality": quality,
                            "language": manifest["source_language"],
                            "tags": manifest.get("tags", []),
                            "required_metrics": manifest.get("required_metrics", []),
                            "status": "complete",
                            "actual_sha256": _sha256_bytes(actual_path.read_bytes()),
                            "routes": actual.get("routes", []),
                            "artifacts": actual.get("artifacts", []),
                            "metrics": metrics,
                        }
                    )
                if cancelled:
                    break
            if cancelled:
                break
        if cancelled:
            break

    if cancelled:
        _write_report(
            run_dir, request, policy, samples, errors, "incomplete", "invalid",
            EXIT_CANCELLED, [],
        )
        return EXIT_CANCELLED

    gate = evaluate_gate(samples, policy, baseline_report)
    status = "complete" if not execution_failed and not input_error and not errors else "incomplete"
    report_gate = gate["gate"] if not (execution_failed or input_error) else "invalid"
    exit_code = _resolve_exit_code(
        input_error=input_error,
        baseline_mismatch=False,
        execution_failed=execution_failed,
        gate=report_gate,
    )
    _write_report(
        run_dir, request, policy, samples, errors, status, report_gate, exit_code,
        gate["groups"],
    )
    print(_result_json(run_dir, exit_code, report_gate, status, request))
    return exit_code


def _resolve_exit_code(
    *,
    input_error: bool,
    baseline_mismatch: bool,
    execution_failed: bool,
    gate: str,
) -> int:
    if input_error:
        return EXIT_INPUT
    if baseline_mismatch:
        return EXIT_BASELINE_MISMATCH
    if execution_failed:
        return EXIT_EXECUTION
    if gate == "fail":
        return EXIT_GATE_FAILED
    if gate == "review_required":
        return EXIT_REVIEW_REQUIRED
    return EXIT_OK


def _result_json(run_dir: Path, exit_code: int, gate: str, status: str, request: dict) -> str:
    report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    return json.dumps(
        {
            "status": status,
            "exit_code": exit_code,
            "gate": gate,
            "run_id": request["run_id"],
            "network": request["runtime"].get("network"),
            "provider_override": report.get("provider_override"),
            "counts": report.get("counts"),
            "executed_routes": sorted(
                {route for s in report.get("samples", []) for route in s.get("routes", [])}
            ),
        },
        ensure_ascii=False,
    )


# --------------------------------------------------------------------------
# Golden access (eval phase only)
# --------------------------------------------------------------------------

def _golden_paths(manifest: dict, work_dir: Path) -> tuple[Path, Path]:
    sample_dir = CORPUS_ROOT / manifest["feature"] / manifest["id"]
    content = sample_dir / manifest["golden"]["content"]
    layout = sample_dir / manifest["golden"]["layout"]
    return content, layout


def _load_golden(manifest: dict, work_dir: Path) -> dict:
    content_path, layout_path = _golden_paths(manifest, work_dir)
    try:
        content = json.loads(content_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise EvalError(f"golden content unreadable: {error}")
    try:
        layout = json.loads(layout_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise EvalError(f"golden layout unreadable: {error}")
    return {"content": content, "layout": layout}


def _inject_gold(manifest: dict, variant: str, work_dir: Path) -> list[dict]:
    """Inject golden input for diagnostic variants. Read by the eval phase only.

    ``gold_text`` injects the golden source text (isolating OCR/ASR/extraction
    errors); ``gold_translation`` injects the golden reference translation
    (isolating typesetting errors). Each injected segment records its
    ``gold_source`` so the two variants are never byte-identical.
    """

    golden = _load_golden(manifest, work_dir)
    segments = []
    for segment in golden["content"].get("segments", []):
        if variant == "gold_translation":
            references = segment.get("translations") or []
            source_text = (
                references[0] if references else segment.get("source_text", "")
            )
            gold_source = "translation"
        else:
            source_text = segment.get("source_text", "")
            gold_source = "source_text"
        segments.append(
            {
                "segment_id": segment.get("segment_id"),
                "source_text": source_text,
                "gold_source": gold_source,
            }
        )
    return segments


def _inject_glossary(manifest: dict, work_dir: Path) -> list[dict]:
    """Inject the golden glossary terms for diagnostic variants.

    Diagnostic gold_text/gold_translation runs translate with the golden term
    translations (``source`` → ``preferred_target``), isolating extraction and
    typeset errors without the product glossary. Read by the eval phase only.
    """

    golden = _load_golden(manifest, work_dir)
    return golden["content"].get("glossary_terms", [])


# --------------------------------------------------------------------------
# Report writing
# --------------------------------------------------------------------------

def _metric_versions(request: dict) -> dict:
    """The metric口径 for this run: package/COMET weights/normalization/tokenizer
    signature. Recorded in the report and compared against the release baseline,
    so a baseline never mixes a changed metric口径 with the current run.
    """

    value = request.get("metric_versions")
    return value if isinstance(value, dict) else {}


def _write_report(
    run_dir: Path,
    request: dict,
    policy: dict,
    samples: list[dict],
    errors: list[dict],
    status: str,
    gate: str,
    exit_code: int,
    groups: list[dict],
) -> None:
    counts = {
        "required_samples": len(samples),
        "completed_samples": sum(1 for s in samples if s["status"] == "complete"),
        "missing_human": sum(
            1
            for s in samples
            if s.get("metrics", {}).get("rubric", {}).get("missing_human")
        ),
    }
    report = {
        "schema_version": 1,
        "run_id": request["run_id"],
        "status": status,
        "gate": gate,
        "exit_code": exit_code,
        "suite": request["suite"],
        "purpose": request["purpose"],
        "network": request.get("runtime", {}).get("network"),
        "corpus_sha256": FIXTURES.corpus_fingerprint(CORPUS_ROOT),
        "policy_sha256": policy["_sha256"],
        "candidate_sha256": _sha256_bytes(_canonical(request["candidate"])),
        "baseline_id": request.get("baseline_id"),
        "platform": {"os": "macos", "arch": "arm64", "backend": PLATFORM_BACKEND},
        "metric_versions": _metric_versions(request),
        "counts": counts,
        "groups": groups,
        "samples": samples,
        "errors": errors,
        "artifacts": [],
        "provider_override": _provider_override(request),
    }
    (run_dir / "report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    (run_dir / "summary.md").write_text(_summary(report), encoding="utf-8")


def _provider_override(request: dict) -> dict | None:
    provider = request.get("candidate", {}).get("provider_profile_snapshot") or {}
    if not provider.get("local", True):
        return {
            "provider": provider.get("provider", "unknown"),
            "local": False,
            "test_override": bool(provider.get("test_override", False)),
        }
    return None


def _summary(report: dict) -> str:
    lines = [
        f"# Eval run {report['run_id']}",
        "",
        f"- status: {report['status']}",
        f"- gate: {report['gate']}",
        f"- exit_code: {report['exit_code']}",
        f"- suite: {report.get('suite')}",
        f"- network: {report.get('network')}",
        f"- counts: {report.get('counts')}",
    ]
    if report.get("provider_override"):
        lines.append(f"- provider override: {report['provider_override']}")
    if report.get("groups"):
        lines.append("")
        lines.append("## Group scores")
        for group in report["groups"]:
            drift = ""
            if group.get("delta") is not None:
                drift = f", baseline={group['baseline_value']:.4f}, delta={group['delta']:+.4f}, drift={'pass' if group['drift_pass'] else 'FAIL'}"
            stratum = f", stratum={group['stratum']}" if group.get("stratum") else ""
            lines.append(
                f"- {group['feature']}/{group['language']}/{group['quality']}"
                f"/{group['metric']}{stratum}: {group['value']:.4f}"
                f" ({'pass' if group['absolute_pass'] else 'FAIL'}){drift}"
            )
    if report.get("errors"):
        lines.append("")
        lines.append("## Errors")
        for error in report["errors"]:
            lines.append(f"- `{error.get('sample')}`: {error.get('reason')}")
    missing_human = [
        s["feature"] + "/" + s["sample_id"] + "/" + s["quality"]
        for s in report.get("samples", [])
        if s.get("metrics", {}).get("rubric", {}).get("missing_human")
    ]
    if missing_human:
        lines.append("")
        lines.append("## Missing human review")
        for key in missing_human:
            lines.append(f"- {key}")
    if report.get("human"):
        lines.append("")
        lines.append("## Human review")
        lines.append(
            f"- records: {report['human'].get('records')} "
            f"(human.jsonl sha256={report['human'].get('sha256')})"
        )
    if report.get("samples"):
        lines.append("")
        lines.append("## Samples")
        for sample in report["samples"]:
            lines.append(
                f"- {sample['feature']}/{sample['sample_id']}/{sample['quality']}: "
                f"{sample['status']} (routes: {', '.join(sample.get('routes', []))})"
            )
    artifacts = [
        artifact
        for sample in report.get("samples", [])
        for artifact in sample.get("artifacts", [])
    ]
    if artifacts:
        lines.append("")
        lines.append("## Artifacts")
        for artifact in artifacts:
            lines.append(
                f"- {artifact.get('path')} ({artifact.get('media_type')}, "
                f"sha256={artifact.get('sha256')})"
            )
    return "\n".join(lines) + "\n"


def _fail(exit_code: int, message: str) -> int:
    print(json.dumps({"status": "error", "exit_code": exit_code, "errors": [message]}, ensure_ascii=False, indent=2))
    return exit_code


# --------------------------------------------------------------------------
# Finalize
# --------------------------------------------------------------------------

HUMAN_FIELDS = (
    "run_id",
    "feature",
    "sample_id",
    "quality",
    "actual_sha256",
    "reviewer",
    "reviewed_at",
    "adequacy",
    "fluency",
    "terminology",
    "defects",
)


def finalize(run_dir: Path, human_path: Path) -> int:
    if not run_dir.is_dir():
        return _fail(EXIT_INPUT, f"run dir missing: {run_dir}")
    try:
        request = json.loads((run_dir / "request.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return _fail(EXIT_INPUT, f"request.json unreadable: {error}")
    policy = load_policy_for(request)

    try:
        report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return _fail(EXIT_INPUT, f"report.json unreadable: {error}")

    if report.get("status") == "incomplete":
        return _fail(EXIT_EXECUTION, "run is incomplete; finalize cannot re-run inference")

    records = _load_human(human_path)
    if isinstance(records, int):
        return records
    human_sha256 = _persist_human(run_dir, records)

    baseline_report = _load_baseline_for(request, policy)
    if isinstance(baseline_report, int):
        return baseline_report

    # Bind human records to samples and recompute rubric. The authoritative
    # sample hash is re-computed from actual.json, never trusted from the report.
    report = _bind_human(report, records, request["run_id"], run_dir)

    gate = evaluate_gate(report["samples"], policy, baseline_report)
    report["gate"] = gate["gate"]
    report["groups"] = gate["groups"]
    report["human"] = {
        "path": "human.jsonl",
        "records": len(records),
        "sha256": human_sha256,
    }
    exit_code = _resolve_exit_code(
        input_error=False,
        baseline_mismatch=False,
        execution_failed=False,
        gate=gate["gate"],
    )
    report["exit_code"] = exit_code
    report["status"] = "complete"
    (run_dir / "report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    (run_dir / "summary.md").write_text(_summary(report), encoding="utf-8")
    return exit_code


def _load_human(path: Path):
    if not path.is_file():
        return _fail(EXIT_INPUT, f"human file missing: {path}")
    records = []
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        return _fail(EXIT_INPUT, f"human file unreadable: {error}")
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        try:
            record = json.loads(line)
        except json.JSONDecodeError as error:
            return _fail(EXIT_INPUT, f"human.jsonl line {number} not JSON: {error}")
        missing = [field for field in HUMAN_FIELDS if field not in record]
        if missing:
            return _fail(EXIT_INPUT, f"human.jsonl line {number} missing: {missing}")
        if BANNED_REVIEWER.search(record.get("reviewer", "")):
            return _fail(
                EXIT_INPUT,
                f"human.jsonl line {number}: reviewer looks like a model judge",
            )
        for axis in ("adequacy", "fluency", "terminology"):
            value = record.get(axis)
            if value is not None and (not isinstance(value, (int, float)) or not 1 <= value <= 5):
                return _fail(EXIT_INPUT, f"human.jsonl line {number}: {axis} must be 1-5")
        records.append(record)
    return records


def _persist_human(run_dir: Path, records: list[dict]) -> str:
    """Write the validated human records into the run dir; return their hash.

    ``human.jsonl`` is the canonical store of the validated records for this run
    and is re-written on every finalize (empty and stale cases included), so the
    run dir always reflects the last validated human input. ``baseline`` copies
    it verbatim, so a promoted baseline keeps its human review.
    """

    content = "".join(
        json.dumps(record, sort_keys=True, ensure_ascii=False) + "\n"
        for record in records
    )
    (run_dir / "human.jsonl").write_text(content, encoding="utf-8")
    return _sha256_bytes(content.encode("utf-8"))


def _bind_human(report: dict, records: list[dict], run_id: str, run_dir: Path) -> dict:
    from metrics import region
    from metrics import rubric

    by_key: dict[tuple, list[dict]] = {}
    for record in records:
        if record["run_id"] != run_id:
            continue
        key = (record["feature"], record["sample_id"], record["quality"])
        by_key.setdefault(key, []).append(record)
    for sample in report["samples"]:
        key = (sample["feature"], sample["sample_id"], sample["quality"])
        matching = by_key.get(key, [])
        # Re-hash the actual.json artifact; never trust the report's stored digest.
        actual_path = (
            run_dir / "samples" / sample["feature"] / sample["sample_id"]
            / sample["quality"] / "actual.json"
        )
        authoritative = (
            _sha256_bytes(actual_path.read_bytes()) if actual_path.is_file() else None
        )
        valid = [
            r
            for r in matching
            if authoritative is not None and r["actual_sha256"] == authoritative
        ]
        if authoritative is not None:
            sample["actual_sha256"] = authoritative
        # Re-bind every human-checkable metric from the supplied human file on
        # every finalize. A sample with no matching record (empty file, stale
        # hash) must revert to missing_human and can never keep an old rubric
        # pass. This recompute is the whole point of a re-run finalize.
        metrics = sample.setdefault("metrics", {})
        if "rubric" in metrics:
            metrics["rubric"] = rubric.rubric_metrics(valid)
        if "structure" in metrics:
            metrics["structure"] = region.structure_metrics(valid)
        if "visual" in metrics:
            metrics["visual"] = region.visual_metrics(valid)
    return report


# --------------------------------------------------------------------------
# Baseline
# --------------------------------------------------------------------------

def baseline(run_dir: Path, baseline_id: str) -> int:
    if not run_dir.is_dir():
        return _fail(EXIT_INPUT, f"run dir missing: {run_dir}")
    try:
        report = json.loads((run_dir / "report.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return _fail(EXIT_INPUT, f"report.json unreadable: {error}")

    if report.get("gate") != "pass" or report.get("status") != "complete":
        reason = report.get("gate", "unknown")
        return _fail(EXIT_BASELINE_MISMATCH, f"report is not pass-gated (gate={reason})")

    target = BASELINES_ROOT / baseline_id
    if target.exists():
        return _fail(EXIT_BASELINE_MISMATCH, f"baseline already exists: {baseline_id}")
    target.mkdir(parents=True, exist_ok=False)
    for name in ("report.json", "summary.md", "request.json", "human.jsonl"):
        source = run_dir / name
        if source.is_file():
            (target / name).write_bytes(source.read_bytes())
    return EXIT_OK


# --------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------

USAGE = """usage:
  eval/run.py run --request <request.json>
  eval/run.py finalize --run-dir <run_dir> --human <human.jsonl>
  eval/run.py baseline --run-dir <run_dir> --baseline-id <id>
"""


def main(argv: list[str]) -> int:
    command = argv[0] if argv else ""
    rest = argv[1:]
    args = dict(zip(rest[::2], rest[1::2]))
    if command == "run" and "--request" in argv:
        return run(Path(args["--request"]))
    if command == "finalize" and "--run-dir" in argv and "--human" in argv:
        return finalize(Path(args["--run-dir"]), Path(args["--human"]))
    if command == "baseline" and "--run-dir" in argv and "--baseline-id" in argv:
        return baseline(Path(args["--run-dir"]), args["--baseline-id"])
    print(USAGE, file=sys.stderr)
    return EXIT_INPUT


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
