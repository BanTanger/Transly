#!/usr/bin/env python3
"""The declared Rust version covers every locked dependency.

`Cargo.toml` promises a minimum Rust version, and every crate in the lock
declares its own. Cargo refuses to build a dependency newer than the installed
toolchain, so the workspace promise is only true when it is at least the
highest dependency minimum. Nothing compared the two, and the declaration
drifted: the workspace said 1.84 while `uuid` already required 1.89 (PR #73
recorded a verification run that could not compile for exactly this reason).

Reads `[workspace.package] rust-version` and `cargo metadata --locked`; no
toolchain is downloaded. A dependency that raises its minimum fails here, so
the bump is a deliberate edit to the contract instead of a surprise on a
contributor's machine.

Usage:
    python3 scripts/check-msrv.py
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def version_tuple(text: str) -> tuple[int, ...]:
    """`1.84`, `1.84.0` and `1.84.0-nightly` compare as numeric prefixes."""
    core = text.split("-", 1)[0].split("+", 1)[0]
    parts: list[int] = []
    for piece in core.split("."):
        if not piece.isdigit():
            raise ValueError(f"not a version: {text!r}")
        parts.append(int(piece))
    while len(parts) < 3:
        parts.append(0)
    return tuple(parts)


def workspace_minimum(root: Path) -> str:
    """`[workspace.package] rust-version`, read without a TOML dependency.

    The gate runs on the system `python3` too, which on macOS is older than
    3.11; a one-key read stays portable.
    """
    in_section = False
    for raw_line in (root / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if line.startswith("["):
            in_section = line == "[workspace.package]"
            continue
        if in_section and line.startswith("rust-version"):
            _, _, value = line.partition("=")
            return value.strip().strip("\"'")
    raise SystemExit("msrv: Cargo.toml has no [workspace.package] rust-version")


def locked_packages(root: Path) -> list[dict]:
    result = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        cwd=root,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise SystemExit(f"msrv: cargo metadata failed\n{result.stderr.strip()}")
    return json.loads(result.stdout)["packages"]


def violations(declared: str, packages: list[dict]) -> list[str]:
    floor = version_tuple(declared)
    found: list[str] = []
    for package in packages:
        required = package.get("rust_version")
        if not required or version_tuple(required) <= floor:
            continue
        found.append(
            f"{package['name']} {package['version']} requires Rust {required} "
            f"(workspace declares {declared})"
        )
    return sorted(found)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check the declared Rust version covers the lock")
    parser.add_argument("--root", type=Path, default=ROOT)
    arguments = parser.parse_args(argv)

    root = arguments.root.resolve()
    declared = workspace_minimum(root)
    problems = violations(declared, locked_packages(root))
    if problems:
        for problem in problems:
            print(f"msrv: {problem}", file=sys.stderr)
        print(
            "msrv: raise [workspace.package] rust-version to the highest requirement "
            "or pin the dependency down",
            file=sys.stderr,
        )
        return 1
    print(f"msrv: every locked dependency builds on Rust {declared}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
