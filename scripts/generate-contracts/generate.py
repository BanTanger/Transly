#!/usr/bin/env python3
"""Generate cross-language contract artifacts from contracts/schema.json.

Usage:
    python3 scripts/generate-contracts/generate.py            # write outputs
    python3 scripts/generate-contracts/generate.py --check    # fail on drift

The authoritative inputs are produced by ``cargo run -p transly-core --bin
export-contracts``. Never hand-edit files under engine/transly_engine/generated or
frontend/src/generated.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import canonical  # noqa: E402
import contract_source  # noqa: E402
import emit  # noqa: E402

DEFAULT_REPO_ROOT = Path(__file__).resolve().parents[2]


def load_source(repo_root: Path) -> contract_source.ContractSource:
    return contract_source.load_source(repo_root / "contracts")


def load_inputs(
    repo_root: Path,
) -> tuple[contract_source.ContractSource, tuple[contract_source.Fixture, ...], object]:
    contracts_dir = repo_root / "contracts"
    source = contract_source.load_source(contracts_dir)
    fixtures = contract_source.load_fixtures(contracts_dir, source)
    default_settings = contract_source.load_default_settings(contracts_dir)
    return source, fixtures, default_settings


def render_outputs(
    source: contract_source.ContractSource,
    fixtures: tuple[contract_source.Fixture, ...],
    default_settings: object,
) -> dict[str, str]:
    outputs = emit.render(source, fixtures, default_settings)
    if emit.render(source, fixtures, default_settings) != outputs:
        raise contract_source.ContractSourceError("generation is not deterministic")
    return outputs


def write_outputs(
    source: contract_source.ContractSource,
    fixtures: tuple[contract_source.Fixture, ...],
    default_settings: object,
    repo_root: Path,
) -> tuple[list[Path], list[Path]]:
    written: list[Path] = []
    unchanged: list[Path] = []
    for relative_path, content in render_outputs(source, fixtures, default_settings).items():
        path = repo_root / relative_path
        text = content
        if path.exists() and path.read_text(encoding="utf-8") == text:
            unchanged.append(path)
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        written.append(path)
    return written, unchanged


def drift(
    source: contract_source.ContractSource,
    fixtures: tuple[contract_source.Fixture, ...],
    default_settings: object,
    repo_root: Path,
) -> list[str]:
    problems: list[str] = []
    for relative_path, content in render_outputs(source, fixtures, default_settings).items():
        path = repo_root / relative_path
        problem = canonical.describe_difference(path, content)
        if problem is not None:
            problems.append(problem)
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    parser.add_argument("--check", action="store_true", help="report drift instead of writing")
    args = parser.parse_args(argv)

    try:
        source, fixtures, default_settings = load_inputs(args.repo_root)
        if args.check:
            problems = drift(source, fixtures, default_settings, args.repo_root)
            for problem in problems:
                print(f"error: {problem}", file=sys.stderr)
            if problems:
                print(
                    "error: generated contracts are stale; rerun python3 scripts/generate-contracts/generate.py",
                    file=sys.stderr,
                )
                return 1
            rendered = render_outputs(source, fixtures, default_settings)
            print(f"generated contracts are current ({len(rendered)} files, {len(source.contracts)} contracts)")
            return 0

        written, unchanged = write_outputs(source, fixtures, default_settings, args.repo_root)
    except contract_source.ContractSourceError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    for path in written:
        print(f"wrote {path}")
    print(f"{len(written)} written, {len(unchanged)} unchanged, {len(source.contracts)} contracts")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
