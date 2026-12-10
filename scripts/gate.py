#!/usr/bin/env python3
"""Run every repository gate from one command.

CI (`.github/workflows/verify.yml`) runs exactly this file, and a developer runs
the same command before pushing. Adding a check means adding a row to `GATES`;
it never means adding another CI step, so the local and CI commands cannot drift.

Usage:
    python3 scripts/gate.py --list
    python3 scripts/gate.py                      # every gate that applies here
    python3 scripts/gate.py --only deps,rust
    python3 scripts/gate.py --skip engine,frontend-build

A gate is one command with a stable name. A missing tool or a gate that exits
non-zero fails the run; nothing is reported as passing unless its command exited
0. `--list` prints the table without running anything.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]


@dataclass(frozen=True)
class Gate:
    name: str
    proves: str
    argv: tuple[str, ...]
    needs: tuple[str, ...] = ()
    # A gate that can only run on one OS (a native toolchain, not a
    # cross-compile). `None` means every host.
    host: str | None = None


def _python(root: Path) -> str:
    """The engine interpreter when its virtualenv exists, else this one.

    Python gates need the engine's test dependencies (`jsonschema`, `pytest`,
    `packaging`). A bare interpreter still runs them; the gate fails with the
    import error, never silently passes.
    """
    for candidate in (
        root / "engine" / ".venv" / "bin" / "python",
        root / "engine" / ".venv" / "Scripts" / "python.exe",
    ):
        if candidate.is_file():
            return str(candidate)
    return sys.executable


def gates(root: Path) -> tuple[Gate, ...]:
    python = _python(root)
    pnpm = shutil.which("pnpm") or "pnpm"
    return (
        Gate(
            "deps",
            "crate layering, feature gates and front-end import rules",
            (python, "scripts/check-dependencies.py"),
            ("cargo",),
        ),
        Gate(
            "version",
            "every recorded product version agrees",
            (python, "scripts/set-version.py", "--check"),
        ),
        Gate(
            "msrv",
            "the declared Rust version covers every locked dependency",
            (python, "scripts/check-msrv.py"),
            ("cargo",),
        ),
        Gate(
            "deps-self-test",
            "the dependency gate rejects every planted violation",
            (python, "scripts/check-dependencies.py", "--self-test"),
        ),
        Gate(
            "contracts",
            "generated Rust/Python/TS contracts match the core export",
            (python, "scripts/generate-contracts/check.py"),
            ("cargo",),
        ),
        Gate(
            "ui-registry",
            "the WebView command registry matches command_specs",
            (python, "scripts/generate-ui-registry.py", "--check"),
        ),
        Gate(
            "messages",
            "every emitted message_key has display copy",
            (python, "scripts/check-message-keys.py"),
        ),
        Gate(
            "pipeline-registry",
            "the Stage registry matches each capability's handlers",
            (python, "scripts/generate-pipeline-registry.py", "--check"),
        ),
        Gate(
            "catalog",
            "the bundled model catalog verifies offline",
            (python, "scripts/build-model-catalog.py", "--verify", "--offline"),
        ),
        Gate(
            "catalog-negative",
            "every catalog mutation is rejected",
            (python, "scripts/catalog-negative-cases.py"),
        ),
        Gate(
            "engine",
            "the Python engine suite",
            (python, "-m", "pytest", "engine/tests", "-q"),
        ),
        Gate(
            "llama-staging",
            "the llama runtime allowlist drops every tool the product never spawns",
            (python, "scripts/stage-llama-runtime.py", "--self-test"),
        ),
        Gate(
            "packaging",
            "the package auditor and builder unit tests",
            (python, "-m", "unittest", "discover", "-s", "packaging/tests"),
        ),
        Gate(
            "frontend-test",
            "the front-end unit and DOM suite",
            (pnpm, "--dir", "frontend", "test"),
            ("pnpm",),
        ),
        Gate(
            "frontend-build",
            "the front-end production build",
            (pnpm, "--dir", "frontend", "build"),
            ("pnpm",),
        ),
        Gate(
            "rust",
            "the Rust workspace suite",
            ("cargo", "test", "--workspace", "--locked"),
            ("cargo",),
        ),
        Gate(
            "windows-target",
            "every Rust target compiles for Windows",
            ("cargo", "check", "--workspace", "--all-targets"),
            ("cargo",),
            host="win32",
        ),
    )


def parse_names(value: str) -> list[str]:
    return [name.strip() for name in value.split(",") if name.strip()]


def select(all_gates: tuple[Gate, ...], only: list[str], skip: list[str]) -> list[Gate]:
    known = {gate.name for gate in all_gates}
    unknown = sorted((set(only) | set(skip)) - known)
    if unknown:
        raise SystemExit(
            f"unknown gate(s): {', '.join(unknown)}\n"
            f"known gates: {', '.join(sorted(known))}"
        )
    chosen = [gate for gate in all_gates if not only or gate.name in only]
    return [gate for gate in chosen if gate.name not in skip]


def run_gate(gate: Gate, root: Path) -> tuple[str, float, int]:
    if gate.host is not None and sys.platform != gate.host:
        # A native target, not a cross-compile: crates with C sources (`ring`)
        # need the platform's SDK headers, which another host does not have.
        print(f"\n=== {gate.name} — SKIP: needs a {gate.host} host", flush=True)
        return "skip", 0.0, 0
    missing = [tool for tool in gate.needs if shutil.which(tool) is None]
    if missing:
        print(f"\n=== {gate.name} — missing tool: {', '.join(missing)}", flush=True)
        return "error", 0.0, 127
    print(f"\n=== {gate.name}: {gate.proves}", flush=True)
    print("+ " + " ".join(gate.argv), flush=True)
    environment = dict(os.environ)
    environment.setdefault("CARGO_TERM_COLOR", "never")
    environment.setdefault("PYTHONDONTWRITEBYTECODE", "1")
    started = time.monotonic()
    result = subprocess.run(gate.argv, cwd=root, env=environment)
    elapsed = time.monotonic() - started
    return ("pass" if result.returncode == 0 else "FAIL"), elapsed, result.returncode


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run every repository gate")
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    parser.add_argument("--list", action="store_true", help="print the gate table and exit")
    parser.add_argument(
        "--all",
        action="store_true",
        help="run every gate (the default; explicit for CI logs)",
    )
    parser.add_argument("--only", default="", help="comma-separated gate names to run")
    parser.add_argument("--skip", default="", help="comma-separated gate names to skip")
    arguments = parser.parse_args(argv)

    root = arguments.root.resolve()
    all_gates = gates(root)

    if arguments.list:
        width = max(len(gate.name) for gate in all_gates)
        for gate in all_gates:
            print(f"{gate.name.ljust(width)}  {gate.proves}")
        return 0

    selected = select(all_gates, parse_names(arguments.only), parse_names(arguments.skip))
    if not selected:
        print("no gates selected", file=sys.stderr)
        return 1

    results = []
    for gate in selected:
        status, elapsed, code = run_gate(gate, root)
        results.append((gate, status, elapsed, code))

    print("\n=== summary")
    width = max(len(gate.name) for gate, *_ in results)
    failed = skipped = 0
    for gate, status, elapsed, code in results:
        print(f"{status.ljust(5)} {gate.name.ljust(width)} {elapsed:7.1f}s  exit {code}")
        if status == "skip":
            skipped += 1
        elif status != "pass":
            failed += 1
    ran = len(results) - skipped
    print(f"\n{ran - failed}/{ran} gates passed, {skipped} skipped")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
