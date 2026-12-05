#!/usr/bin/env python3
"""Verify each T29 frozen package's SHA-256 and build_id before installing.

This is the second-opinion gate that runs before the `desktop-acceptance` driver
scenario touches any archive: for every frozen platform/arch in
`verification/packaging/frozen-packages.json`, it re-hashes the artifact and
reads the bundle's own `build-manifest.json` to confirm the recorded build_id,
so a T29 re-freeze that changes a package fails here first and invalidates the
T28 evidence.

The archives are the gitignored T29 freeze outputs. Stage them next to the
manifest, or pass `--artifacts <dir>`:

    python3 tests/desktop/verify_frozen.py
    python3 tests/desktop/verify_frozen.py --artifacts .audit/t28/packages

Exit code is non-zero when any archive is missing, its SHA-256 drifts, or its
bundled build_id does not match the frozen record.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
import tempfile
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
MANIFEST = REPO_ROOT / "verification" / "packaging" / "frozen-packages.json"

DEFAULT_ARTIFACT_DIRS = (
    REPO_ROOT / ".audit" / "t28" / "packages",
    REPO_ROOT / "artifacts",
)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--artifacts",
        type=Path,
        default=None,
        help="directory holding the frozen A/B archives (default: .audit/t28/packages, then artifacts/)",
    )
    args = parser.parse_args()

    if not MANIFEST.is_file():
        print(f"error: {MANIFEST} not found", file=sys.stderr)
        return 1

    frozen = json.loads(MANIFEST.read_text())
    failures: list[str] = []
    checked = 0

    for key, entry in frozen.get("packages", {}).items():
        if entry.get("status") != "frozen":
            print(f"{key}: not-verified ({'; '.join(entry.get('reasons', []))})")
            continue
        for label, variant in entry.get("variants", {}).items():
            checked += 1
            artifact = _resolve(args.artifacts, variant["artifact"])
            if artifact is None:
                failures.append(f"{key}/{label}: artifact {variant['artifact']} not staged")
                continue
            digest = _sha256(artifact)
            expected = variant["artifact_sha256"]
            if digest != expected:
                failures.append(
                    f"{key}/{label}: SHA-256 mismatch expected {expected} measured {digest}"
                )
                continue
            build_id = _bundled_build_id(artifact)
            expected_build = variant["build_id"]
            if build_id != expected_build:
                failures.append(
                    f"{key}/{label}: build_id mismatch expected {expected_build} got {build_id}"
                )
                continue
            print(f"{key}/{label}: PASS sha256 {digest[:16]}… build {expected_build}")

    if failures:
        for failure in failures:
            print(f"FAIL {failure}", file=sys.stderr)
        print(f"verify-frozen: {len(failures)}/{checked} package(s) failed", file=sys.stderr)
        return 1
    print(f"verify-frozen: {checked}/{checked} frozen package(s) verified")
    return 0


def _resolve(artifacts: Path | None, relative: str) -> Path | None:
    name = Path(relative).name
    candidates = []
    if artifacts is not None:
        candidates.append(artifacts / name)
    candidates.extend(directory / name for directory in DEFAULT_ARTIFACT_DIRS)
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def _sha256(path: Path) -> str:
    hasher = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def _bundled_build_id(artifact: Path) -> str:
    """Read the build_id from the archive's own build-manifest.json without
    trusting the outer frozen record."""
    with tempfile.TemporaryDirectory(prefix="transly-verify-") as tmp:
        with zipfile.ZipFile(artifact) as archive:
            names = [n for n in archive.namelist() if n.endswith("build-manifest.json")]
            if not names:
                return "<no build-manifest.json>"
            content = archive.read(names[0])
        manifest = json.loads(content)
        return manifest.get("build_id", "<missing build_id>")


if __name__ == "__main__":
    sys.exit(main())
