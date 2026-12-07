#!/usr/bin/env python3
"""Write the product version into every file that records it.

The version lives in five places and the packager cross-checks some of them:
``Cargo.toml`` (workspace), the workspace entries of ``Cargo.lock``,
``src-tauri/tauri.conf.json`` (the packager refuses a mismatch with the
workspace), ``frontend/package.json`` and ``engine/pyproject.toml`` (recorded in
the build manifest as ``engine_version``). Editing them by hand drifts, so the
release workflow and developers use this script.

Usage:
    python3 scripts/set-version.py --check
    python3 scripts/set-version.py --set 0.2.0
    python3 scripts/set-version.py --bump patch --base 0.1.0
    python3 scripts/set-version.py --bump minor --base 0.1.0 --dry-run

``--bump`` without ``--base`` reads the current version from ``Cargo.toml``.
The final version is printed as ``version=X.Y.Z`` on the last line.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

VERSION_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")


def fail(message: str) -> "NoReturn":
    print(f"set-version: {message}", file=sys.stderr)
    raise SystemExit(1)


def read_text(path: Path) -> str:
    if not path.is_file():
        fail(f"{path.relative_to(ROOT)} is missing")
    return path.read_text(encoding="utf-8")


def write_text(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")


def parse_version(value: str) -> tuple[int, int, int]:
    match = VERSION_RE.match(value.strip())
    if not match:
        fail(f"{value!r} is not a MAJOR.MINOR.PATCH version")
    return tuple(int(part) for part in match.groups())  # type: ignore[return-value]


def format_version(parts: tuple[int, int, int]) -> str:
    return "%d.%d.%d" % parts


def section(text: str, header: str) -> re.Match[str]:
    pattern = re.compile(r"^\[%s\](.*?)(?=^\[|\Z)" % re.escape(header), re.M | re.S)
    match = pattern.search(text)
    if not match:
        fail(f"missing [{header}] section")
    return match


def read_cargo_version(text: str) -> str:
    match = re.search(r'^version\s*=\s*"([^"]+)"', section(text, "workspace.package").group(1), re.M)
    if not match:
        fail("Cargo.toml [workspace.package] has no version")
    return match.group(1)


def replace_cargo_version(text: str, version: str) -> str:
    match = section(text, "workspace.package")
    body = match.group(1)
    replaced, count = re.subn(r'^version\s*=\s*"[^"]+"', 'version = "%s"' % version, body, count=1, flags=re.M)
    if count != 1:
        fail("Cargo.toml [workspace.package] has no version line")
    return text[: match.start(1)] + replaced + text[match.end(1) :]


def workspace_members(text: str) -> list[str]:
    body = section(text, "workspace").group(1)
    members_match = re.search(r"^members\s*=\s*\[(.*?)\]", body, re.M | re.S)
    if not members_match:
        fail("Cargo.toml [workspace] has no members list")
    return re.findall(r'"([^"]+)"', members_match.group(1))


def member_package_name(member: str) -> str:
    text = read_text(ROOT / member / "Cargo.toml")
    match = re.search(r'^name\s*=\s*"([^"]+)"', section(text, "package").group(1), re.M)
    if not match:
        fail(f"{member}/Cargo.toml [package] has no name")
    return match.group(1)


def replace_lock_versions(text: str, names: list[str], version: str) -> str:
    for name in names:
        pattern = re.compile(
            r'(\[\[package\]\]\nname = "%s"\nversion = )"[^"]+"' % re.escape(name)
        )
        text, count = pattern.subn(r'\g<1>"%s"' % version, text)
        if count != 1:
            fail(f"Cargo.lock has {count} entries for workspace package {name!r}, expected 1")
    return text


def lock_versions(text: str, names: list[str]) -> dict[str, list[str]]:
    found: dict[str, list[str]] = {}
    for name in names:
        pattern = re.compile(
            r'\[\[package\]\]\nname = "%s"\nversion = "([^"]+)"' % re.escape(name)
        )
        found[name] = pattern.findall(text)
    return found


def read_json_version(path: Path) -> str:
    document = json.loads(read_text(path))
    version = document.get("version")
    if not isinstance(version, str):
        fail(f"{path.relative_to(ROOT)} has no string version")
    return version


def write_json_version(path: Path, version: str) -> None:
    document = json.loads(read_text(path))
    document["version"] = version
    write_text(path, json.dumps(document, ensure_ascii=False, indent=2) + "\n")


def read_engine_version(path: Path) -> str:
    match = re.search(r'^version\s*=\s*"([^"]+)"', section(read_text(path), "project").group(1), re.M)
    if not match:
        fail(f"{path.relative_to(ROOT)} [project] has no version")
    return match.group(1)


def write_engine_version(path: Path, version: str) -> None:
    text = read_text(path)
    match = section(text, "project")
    replaced, count = re.subn(
        r'^version\s*=\s*"[^"]+"', 'version = "%s"' % version, match.group(1), count=1, flags=re.M
    )
    if count != 1:
        fail(f"{path.relative_to(ROOT)} [project] has no version line")
    write_text(path, text[: match.start(1)] + replaced + text[match.end(1) :])


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--check", action="store_true", help="verify every recorded version agrees")
    group.add_argument("--set", metavar="VERSION", help="write this exact version")
    group.add_argument(
        "--bump",
        choices=("patch", "minor", "major"),
        help="increment the current (or --base) version",
    )
    parser.add_argument("--base", metavar="VERSION", help="version to increment; default: Cargo.toml")
    parser.add_argument("--dry-run", action="store_true", help="print the version without writing")
    args = parser.parse_args(argv)

    cargo = ROOT / "Cargo.toml"
    lock = ROOT / "Cargo.lock"
    tauri = ROOT / "src-tauri" / "tauri.conf.json"
    frontend = ROOT / "frontend" / "package.json"
    engine = ROOT / "engine" / "pyproject.toml"

    cargo_text = read_text(cargo)
    names = [member_package_name(member) for member in workspace_members(cargo_text)]
    current = read_cargo_version(cargo_text)

    if args.check:
        recorded = {
            "Cargo.toml": current,
            "src-tauri/tauri.conf.json": read_json_version(tauri),
            "frontend/package.json": read_json_version(frontend),
            "engine/pyproject.toml": read_engine_version(engine),
        }
        for name, versions in lock_versions(read_text(lock), names).items():
            recorded[f"Cargo.lock:{name}"] = ",".join(versions) or "<missing>"
        mismatched = {where: value for where, value in recorded.items() if value != current}
        if mismatched:
            for where, value in mismatched.items():
                print(f"{where} = {value} (expected {current})", file=sys.stderr)
            return 1
        print("version=%s" % current)
        return 0

    if args.set:
        version = format_version(parse_version(args.set))
    else:
        base = parse_version(args.base or current)
        major, minor, patch = base
        if args.bump == "major":
            version = format_version((major + 1, 0, 0))
        elif args.bump == "minor":
            version = format_version((major, minor + 1, 0))
        else:
            version = format_version((major, minor, patch + 1))

    if args.dry_run:
        print("version=%s" % version)
        return 0

    write_text(cargo, replace_cargo_version(cargo_text, version))
    write_text(lock, replace_lock_versions(read_text(lock), names, version))
    write_json_version(tauri, version)
    write_json_version(frontend, version)
    write_engine_version(engine, version)
    print("version=%s" % version)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
