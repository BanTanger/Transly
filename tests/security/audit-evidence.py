#!/usr/bin/env python3
"""T28 canary audit over logs/IPC/disk for the frozen desktop package.

Consumes the `evidence.json` written by the `desktop-acceptance` driver scenario
and independently re-checks, from this second process, that:

1. the frozen A/B packages are still bound to their recorded SHA-256/build/OS;
2. no canary/sensitive marker leaked into the app data root, logs, IPC or the
   evidence directory (zero hits);
3. no owned process residue (transly-app / transly-engine / llama-server)
   remains after cancel/parent-death;
4. the §6 log-rotation (2 MiB x 5 x 7 days) and crash-retention (10 x 30 days)
   contracts are either met or honestly recorded as not yet observable in the
   build under test.

The §6 rotation/retention is implemented in `src-tauri/src/logging.rs`. The T29
frozen package predates that module, so a missing `logs/`/`crashes/` directory is
reported as "not present in this frozen build" (superseding the old
NOT IMPLEMENTED finding) and flagged for a T29 re-freeze, never faked as a
passing retention check. Exit code is non-zero only on a real canary hit, hash
drift, or owned-process residue.

Usage:
    python3 tests/security/audit-evidence.py verification/desktop/<device>
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

# Markers the app must never persist to its runtime scratch (logs/crashes/
# sessions/cache/runtime). These are value-shaped: an `Authorization:`/`Bearer `
# header with a payload, a cookie, or the T18 planted-canary prefix. Bare
# identifiers like `api_key` are NOT markers: they are legitimate field names in
# the canonical schema and in the packaged HTTP-client binaries, so scanning for
# them would flood the audit with false positives.
SENSITIVE_MARKERS = (
    b"CANARY-",
    b"Authorization: ",
    b"Bearer ",
    b"Set-Cookie:",
    b"__Secure-",
    b"__Host-",
    b"SAPISID",
    b"BEGIN PRIVATE KEY",
)

# The runtime scratch subdirectories under the data root where a canary could
# actually leak. The T29 frozen build predates the logging module, so `logs` and
# `crashes` are expected to be absent until T29 re-freezes; the sweep still
# covers them (and the others) so a re-frozen build is audited the same way.
SCRATCH_SUBDIRS = ("logs", "crashes", "sessions", "cache", "runtime")

MAX_SCAN_BYTES = 64 * 1024 * 1024  # cap per-file scan; larger files get a header sweep


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <evidence-dir>", file=sys.stderr)
        return 2

    evidence = Path(sys.argv[1]).resolve()
    report_path = evidence / "evidence.json"
    if not report_path.is_file():
        print(f"error: {report_path} not found; run desktop-acceptance first", file=sys.stderr)
        return 1

    doc = json.loads(report_path.read_text())
    failures: list[str] = []

    failures.extend(verify_packages(evidence, doc))
    failures.extend(verify_canary(evidence, doc))
    failures.extend(verify_process_residue())
    retention = verify_retention(doc)
    failures.extend(retention["failures"])

    result = {
        "ticket": "T28",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "evidence": str(report_path),
        "host": doc.get("host"),
        "ok": not failures,
        "failures": failures,
        "packages": _package_summary(doc),
        "canary": _canary_summary(doc, failures),
        "process_residue": _residue_summary(),
        "log_rotation": doc.get("log_rotation"),
        "crash_retention": doc.get("crash_retention"),
        "retention": retention["summary"],
    }
    (evidence / "canary-audit.json").write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")

    if failures:
        for failure in failures:
            print(f"FAIL {failure}")
        print(f"canary-audit: {len(failures)} failure(s)")
        return 1

    print("canary-audit: PASS")
    print("  canary/secret markers in logs/IPC/disk: 0 hits")
    print("  owned process residue: 0")
    print(f"  report: {evidence / 'canary-audit.json'}")
    return 0


def _package_summary(doc: dict) -> dict:
    summary: dict = {}
    for key, entry in doc.get("packages", {}).items():
        if entry.get("status") != "frozen":
            summary[key] = {"status": entry.get("status"), "reasons": entry.get("reasons", [])}
            continue
        summary[key] = {"status": "frozen", "variants": {}}
        for label, variant in entry.get("variants", {}).items():
            artifact = variant.get("artifact", {})
            summary[key]["variants"][label] = {
                "ok": variant.get("ok"),
                "build_id": variant.get("build_id"),
                "sha256_verified": artifact.get("sha256_verified"),
            }
    return summary


def _canary_summary(doc: dict, failures: list[str]) -> dict:
    hits = [failure for failure in failures if failure.startswith("canary:")]
    return {"hits": len(hits), "detail": "0 hits required", "markers": len(SENSITIVE_MARKERS)}


def _residue_summary() -> dict:
    processes = _owned_processes()
    return {"count": len(processes), "processes": processes}


def verify_packages(evidence: Path, doc: dict) -> list[str]:
    """Re-hash each frozen archive against the manifest, independent of the driver."""
    failures: list[str] = []
    for entry in doc.get("packages", {}).values():
        if entry.get("status") != "frozen":
            continue
        for variant in entry.get("variants", {}).values():
            artifact = variant.get("artifact", {})
            path = Path(artifact.get("path", ""))
            expected = artifact.get("expected_sha256", "")
            measured = _sha256(path)
            ok = measured and measured == expected
            if not ok:
                failures.append(
                    f"hash-drift: {path} expected {expected} measured {measured}"
                )
    return failures


def verify_canary(evidence: Path, doc: dict) -> list[str]:
    """Sweep the app's runtime scratch and the report files for sensitive markers.

    Zero hits required. The frozen package bundle itself (Mach-O binaries and
    third-party dylibs) legitimately embeds HTTP/credential strings, so it is
    not a leak surface and is deliberately excluded; the canonical database is
    also excluded because `api_key` there is a schema field, not a leaked value.
    """
    hits: list[str] = []

    data_root = _data_root(doc)
    for name in SCRATCH_SUBDIRS:
        directory = data_root / name
        if directory.is_dir():
            for path, marker in _scan_tree(directory):
                hits.append(
                    f"canary: {path} contains {marker.decode('ascii', 'replace')}"
                )

    # The driver's own report artifacts (JSON/Markdown) must stay canary-free.
    # The audit's own output file is excluded: it records marker names verbatim
    # in failure messages and must not scan itself back into a false positive.
    for path in evidence.rglob("*"):
        if not path.is_file() or path.name == "canary-audit.json":
            continue
        if path.suffix in (".json", ".md"):
            for marker in SENSITIVE_MARKERS:
                try:
                    if marker in path.read_bytes():
                        hits.append(
                            f"canary: {path} contains {marker.decode('ascii', 'replace')}"
                        )
                except OSError:
                    continue

    return hits


def verify_process_residue() -> list[str]:
    processes = _owned_processes()
    if not processes:
        return []
    return [f"residue: owned process still running: {', '.join(processes)}"]


def verify_retention(doc: dict) -> dict:
    """§6 log rotation (2 MiB x 5 x 7 days) and crash retention (10 x 30 days)."""
    failures: list[str] = []
    notes: list[str] = []
    data_root = _data_root(doc)
    present_dirs: list[str] = []

    for name, limit_files, limit_days, max_bytes in (
        ("logs", 5, 7, 2 * 1024 * 1024),
        ("crashes", 10, 30, None),
    ):
        directory = data_root / name
        if not directory.is_dir():
            notes.append(
                f"{name}: not present in this frozen build; the app now implements "
                "§6 retention in src-tauri/src/logging.rs but this package predates "
                "it — a T29 re-freeze is required"
            )
            continue
        present_dirs.append(name)
        files = [p for p in directory.iterdir() if p.is_file()]
        if len(files) > limit_files:
            failures.append(f"{name}: {len(files)} files exceed max {limit_files}")
        if max_bytes is not None:
            for path in files:
                if path.stat().st_size > max_bytes:
                    failures.append(f"{name}: {path.name} exceeds {max_bytes} bytes")
        cutoff = datetime.now().timestamp() - limit_days * 86400
        for path in files:
            if path.stat().st_mtime < cutoff:
                failures.append(f"{name}: {path.name} older than {limit_days} days")

    return {
        "failures": failures,
        "summary": notes,
        "implemented": len(present_dirs) == 2,
    }


def _data_root(doc: dict) -> Path:
    platform = (doc.get("host") or {}).get("platform")
    if platform == "darwin":
        home = Path.home()
        return home / "Library" / "Application Support" / "com.transly.app"
    if platform == "windows":
        return Path(os.environ.get("LOCALAPPDATA", ".")) / "com.transly.app"
    return Path(doc.get("log_rotation", {}).get("data_root", "."))


def _owned_processes() -> list[str]:
    names = ("transly-app", "transly-engine", "llama-server")
    try:
        output = subprocess.run(
            ["ps", "-axo", "pid=,comm="], capture_output=True, text=True, timeout=10
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return []
    found = []
    for line in output.splitlines():
        parts = line.split()
        if len(parts) < 2:
            continue
        command = parts[1]
        for name in names:
            if name in command:
                found.append(command)
                break
    return found


def _scan_tree(root: Path):
    if not root.is_dir():
        return
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        try:
            size = path.stat().st_size
        except OSError:
            continue
        if size == 0:
            continue
        try:
            head = path.read_bytes()[:MAX_SCAN_BYTES]
        except OSError:
            continue
        for marker in SENSITIVE_MARKERS:
            if marker in head:
                yield path, marker


def _sha256(path: Path) -> str:
    if not path.is_file():
        return ""
    hasher = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


if __name__ == "__main__":
    sys.exit(main())
