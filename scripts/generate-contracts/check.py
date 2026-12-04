#!/usr/bin/env python3
"""Verify that generated Python/TypeScript contracts are current and faithful.

Run after ``cargo run -p transly-core --bin export-contracts`` and after changing
the generator:

    engine/.venv/bin/python scripts/generate-contracts/check.py

Checks:
1. every generated artifact is byte-identical to a fresh deterministic render;
2. the shared fixtures produce their declared valid/invalid result through the
   generated Python validators (schema plus x-transly rules);
3. contracts/default-settings.json validates as Settings.

Exit code 0 means current and consistent. Any drift or wrong fixture verdict is an
error; the check never rewrites files and never accepts stale output.
"""

from __future__ import annotations

import argparse
import importlib
import sys
import subprocess
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import contract_source  # noqa: E402
import generate  # noqa: E402

DEFAULT_REPO_ROOT = Path(__file__).resolve().parents[2]
REQUIRED_BOTH_WAYS = ("Job", "JobError", "Settings")
REQUIRED_INVARIANT_COVERAGE = ("StagePath", "StateTransition")


def _load_generated(repo_root: Path):
    engine_dir = str(repo_root / "engine")
    if engine_dir not in sys.path:
        sys.path.insert(0, engine_dir)
    return importlib.import_module("transly_engine.generated")


def _check_fixtures(
    generated,
    source: contract_source.ContractSource,
    fixtures: tuple[contract_source.Fixture, ...],
) -> list[str]:
    problems: list[str] = []
    seen: dict[str, set[bool]] = {name: set() for name in source.contracts}
    for fixture in fixtures:
        actual = generated.is_valid(fixture.contract, fixture.value)
        seen[fixture.contract].add(fixture.valid)
        if actual != fixture.valid:
            detail = ""
            if not actual:
                try:
                    generated.validate(fixture.contract, fixture.value)
                except generated.ContractViolation as error:
                    detail = "; ".join(error.errors[:3])
            problems.append(
                f"fixture {fixture.name!r} ({fixture.contract}) expected valid={fixture.valid}, "
                f"got valid={actual}" + (f": {detail}" if detail else "")
            )
            continue
        if not fixture.valid:
            try:
                generated.validate(fixture.contract, fixture.value)
            except generated.ContractViolation as error:
                if not error.errors:
                    problems.append(f"fixture {fixture.name!r} rejected without a reason")
            else:
                problems.append(f"fixture {fixture.name!r} was expected to raise ContractViolation")

    for name in {*REQUIRED_BOTH_WAYS, *(rule.contract for rule in source.rules)}:
        if name in seen and seen[name] != {True, False}:
            problems.append(f"contract {name!r} needs both valid and invalid fixtures, found {sorted(seen[name])}")
    uncovered = sorted(name for name, kinds in seen.items() if not kinds)
    if uncovered:
        problems.append(f"contracts without any fixture: {uncovered}")
    return problems


def _check_default_settings(generated, source: contract_source.ContractSource, defaults: object) -> list[str]:
    if "Settings" not in source.contracts:
        return ["x-transly.contracts must include Settings"]
    problems: list[str] = []
    if not generated.is_valid("Settings", defaults):
        try:
            generated.validate("Settings", defaults)
        except generated.ContractViolation as error:
            problems.append("default Settings is invalid: " + "; ".join(error.errors[:5]))
        else:
            problems.append("default Settings is invalid")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    args = parser.parse_args(argv)
    with tempfile.TemporaryDirectory(prefix="transly-contract-check-") as directory:
        result = subprocess.run(
            ["cargo", "run", "--quiet", "--locked", "-p", "transly-core",
             "--bin", "export-contracts", "--", "--out", directory],
            cwd=args.repo_root, capture_output=True, text=True,
        )
        if result.returncode:
            print(result.stderr, file=sys.stderr)
            return 1
        for name in ("schema.json", "fixtures.json", "default-settings.json"):
            committed = args.repo_root / "contracts" / name
            if not committed.exists() or committed.read_bytes() != (Path(directory) / name).read_bytes():
                print(f"error: contracts/{name} differs from authoritative Rust export", file=sys.stderr)
                return 1

    try:
        source, fixtures, defaults = generate.load_inputs(args.repo_root)
    except contract_source.ContractSourceError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    try:
        problems = generate.drift(source, fixtures, defaults, args.repo_root)
    except contract_source.ContractSourceError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        print(
            "error: generated contracts are stale; rerun python3 scripts/generate-contracts/generate.py",
            file=sys.stderr,
        )
        return 1

    try:
        generated = _load_generated(args.repo_root)
    except ImportError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    problems = _check_fixtures(generated, source, fixtures)
    problems.extend(_check_default_settings(generated, source, defaults))
    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        return 1

    valid_count = sum(1 for fixture in fixtures if fixture.valid)
    print(
        f"contracts verified: {len(source.contracts)} contracts, {len(fixtures)} fixtures "
        f"({valid_count} valid / {len(fixtures) - valid_count} invalid), default Settings ok"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
