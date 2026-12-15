#!/usr/bin/env python3
"""Smoke-audit a real Transly desktop package.

Usage:
    python scripts/audit-package.py --package src-tauri/target/release/bundle/macos/Transly.app \
        --checks resources,handshake,exit

The audit is deliberately independent of the engine's Python package: it launches
the bundled executable with an empty PATH and without the build environment, then
speaks the frozen JSONL protocol itself. ``resources`` inspects the staged onedir,
manifest, llama runtime closure and forbidden artifacts; ``handshake`` proves
hello and ping with no system Python in the process tree; ``exit`` proves a
bounded shutdown and EOF exit with no owned process left behind.

T29 extends this same script. Do not add a second packager or auditor.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import queue
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "packaging"))

import transly_macho as macho  # noqa: E402
import package_build as build  # noqa: E402

PROTOCOL_VERSION = 1
MAX_FRAME_BYTES = 1 << 20
WEIGHT_SUFFIXES = {
    ".gguf",
    ".ggml",
    ".safetensors",
    ".onnx",
    ".pt",
    ".pth",
    ".mlmodel",
    ".tflite",
}
USER_DATA_SUFFIXES = {".db", ".sqlite", ".sqlite3"}
USER_DATA_NAME_SUFFIXES = ("-wal", "-shm", "-journal")
SENSITIVE_NAMES = {
    "token.json",
    "profile.dat",
    "credentials.json",
    "auth.json",
    "secret.json",
    "secrets.json",
    "cookies.json",
    "cookies.sqlite",
    "id_rsa",
    "id_ed25519",
}
SENSITIVE_SUFFIXES = {".p12", ".pfx", ".key", ".keychain", ".keystore"}
UPDATER_NAMES = {"latest.json", "update.json", "updater.json"}
# The individual checks. ``all`` is the T29 release gate: every check must pass
# before a package can be frozen. ``smoke`` is the T04 subset that existed before
# T29; a second auditor must not be created.
CHECKS = (
    "resources",
    "handshake",
    "exit",
    "signing",
    "zip-roundtrip",
    "nsis-peruser",
    "notices-sbom",
    "compatibility",
    "clean-install",
    "pdf",
    "overwrite-survival",
)
# ``all`` is the T29 release gate: every per-package check must pass before a
# package can be frozen. ``nsis-peruser`` is config-only (it reads
# ``tauri.windows.conf.json``, not a built installer), so it runs on every host;
# a non-Windows host verifies the config and records the NSIS runtime itself as
# NOT VERIFIED. ``clean-install`` runs the host's path and records the other
# runtime as NOT VERIFIED. ``overwrite-survival`` is a cross-package A→B audit
# (it needs ``--overwrite-with``) and is excluded from the per-package gate.
ALL_CHECKS = tuple(name for name in CHECKS if name != "overwrite-survival")
GPL_MARKERS = {"COPYING.GPL", "COPYING.LGPL", "LICENSE-GPL", "LICENSE.GPL"}
FFMPEG_NAMES = {"ffmpeg", "ffprobe", "ffplay"}
FFMPEG_LIB_PREFIXES = ("libav", "libsw", "libpostproc")
# ``docs/design/20-desktop-integration.md`` §5: the fixed install path a manual
# replacement targets, and §6: the single data root. The canonical values live
# in ``package_build`` so the builder and the auditor cannot drift apart.
INSTALL_PATHS = build.INSTALL_PATHS
DATA_ROOTS = build.DATA_ROOTS
# ``docs/design/20-desktop-integration.md`` §1: the engine control thread exits
# within 3s of stdin EOF. The audit enforces that deadline, not a looser one.
EOF_EXIT_DEADLINE = 3.0
EOF_EXIT_OBSERVATION = EOF_EXIT_DEADLINE + 2.0
# ``engine.shutdown`` carries ``deadline_ms``; the app asks for 3s
# (``src-tauri/src/bootstrap.rs`` SHUTDOWN_DEADLINE) so the audit holds the
# engine to the same bound instead of waiting longer than the app would.
SHUTDOWN_DEADLINE = 3.0
SHUTDOWN_OBSERVATION = SHUTDOWN_DEADLINE + 2.0
MINIMUM_OS_SCHEMA = {"darwin": "13.0", "windows": "10.0.19045"}
# The window labels a capability may target. T22 delivered a floating-ball
# WebView and T33 a subtitle bar; any other label is refused so a stray
# capability cannot quietly widen the WebView ACL.
CAPABILITY_WINDOWS = {"launcher", "main", "floating-ball", "speech-bar"}


class AuditError(RuntimeError):
    pass


@dataclass
class Report:
    failures: list[str] = field(default_factory=list)
    notes: list[str] = field(default_factory=list)

    def fail(self, message: str) -> None:
        self.failures.append(message)

    def note(self, message: str) -> None:
        self.notes.append(message)

    def require(self, condition: bool, message: str) -> None:
        if not condition:
            self.fail(message)


# ---------------------------------------------------------------------------
# Package layout
# ---------------------------------------------------------------------------


def resolve_resource_dir(package: Path) -> Path:
    package = package.resolve()
    for candidate in (package / "Contents" / "Resources", package):
        if candidate.is_dir() and (
            (candidate / "sidecar").exists()
            or (candidate / "build-manifest.json").is_file()
            or (candidate / "runtime").exists()
        ):
            return candidate
    raise AuditError(
        f"{package} is not a Transly app bundle or staged desktop-resources directory"
    )


def engine_executable(resources: Path) -> Path:
    suffix = ".exe" if sys.platform == "win32" else ""
    return resources / "sidecar" / "transly-engine" / f"transly-engine{suffix}"


def read_manifest(resources: Path) -> dict:
    path = resources / "build-manifest.json"
    if not path.is_file():
        raise AuditError("build-manifest.json is missing from the package resources")
    text = path.read_text(encoding="utf-8-sig")
    try:
        document = json.loads(text)
    except json.JSONDecodeError as error:
        raise AuditError(f"build-manifest.json is not valid JSON: {error}") from error
    if not isinstance(document, dict):
        raise AuditError("build-manifest.json must be an object")
    return document


def _host_names() -> tuple[str, str]:
    platform_name = "darwin" if sys.platform == "darwin" else "windows"
    machine = os.uname().machine if hasattr(os, "uname") else os.environ.get("PROCESSOR_ARCHITECTURE", "")
    arch = "aarch64" if machine in {"arm64", "aarch64"} else "x86_64"
    return platform_name, arch


def _semver(value: object) -> bool:
    return isinstance(value, str) and bool(re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?", value))


is_macho = macho.is_macho
macho_or_pe = macho.macho_or_pe
macho_minimum_os = macho.minimum_os
native_architectures = macho.native_architectures
_version_key = macho.version_tuple


def dylib_references(path: Path) -> list[str]:
    result = subprocess.run(["otool", "-L", str(path)], capture_output=True, text=True)
    if result.returncode != 0:
        return []
    return [line.strip().split(" (", 1)[0] for line in result.stdout.splitlines()[1:] if line.strip()]


def dylib_rpaths(path: Path) -> list[str]:
    result = subprocess.run(["otool", "-l", str(path)], capture_output=True, text=True)
    if result.returncode != 0:
        return []
    return re.findall(r"^\s*path\s+(.+?)\s+\(offset", result.stdout, re.M)


def check_runtime(resources: Path, manifest: dict, report: Report) -> None:
    root = resources / "runtime" / "llama"
    if not root.is_dir() or not any(path.is_dir() for path in root.iterdir()):
        # A release package ships no llama.cpp runtime (issue #121); the app
        # links to the pinned release instead, so there is nothing to verify.
        # The smoke profile still stages one and is checked below.
        return
    announced = manifest.get("backend_names")
    if not isinstance(announced, list) or not announced:
        report.fail("build-manifest backend_names is missing")
        announced = []
    actual = sorted(path.name for path in root.iterdir() if path.is_dir())
    for backend in announced:
        if backend not in actual:
            report.fail(f"build-manifest backend {backend!r} has no runtime directory")
    for directory in sorted(path for path in root.iterdir() if path.is_dir()):
        executable = directory / ("llama-server.exe" if sys.platform == "win32" else "llama-server")
        if not executable.is_file():
            report.fail(f"runtime/llama/{directory.name} has no llama-server")
            continue
        _, host_arch = _host_names()
        if host_arch not in native_architectures(executable):
            report.fail(f"runtime/llama/{directory.name}/llama-server is not built for {host_arch}")
        # The llama.cpp MIT license is the one notice a backend must carry; a
        # provenance note or an AUTHORS list is not a substitute for it.
        if not (directory / "LICENSE").is_file():
            report.fail(f"runtime/llama/{directory.name} has no LICENSE notice")
        if sys.platform == "darwin":
            for staged in sorted(directory.iterdir()):
                if not staged.is_file() or not is_macho(staged):
                    continue
                rpaths = dylib_rpaths(staged)
                for reference in dylib_references(staged):
                    if reference.startswith(("/usr/lib/", "/System/")):
                        continue
                    if Path(reference).name == staged.name:
                        continue
                    if reference.startswith("@loader_path/"):
                        resolved = directory / reference.removeprefix("@loader_path/")
                    elif reference.startswith("@rpath/"):
                        resolved = directory / Path(reference).name
                        if "@loader_path" not in rpaths:
                            report.fail(
                                f"{staged.name} uses @rpath without a @loader_path rpath"
                            )
                    else:
                        report.fail(
                            f"{staged.name} keeps absolute dependency {reference}; "
                            "the llama runtime is not self-contained"
                        )
                        continue
                    if not resolved.is_file():
                        report.fail(f"{staged.name} dependency {reference} does not resolve")


def check_forbidden(bundle_root: Path, resources: Path, report: Report) -> None:
    engine = engine_executable(resources)
    engines = [
        path
        for path in bundle_root.rglob("*")
        if path.is_file() and path.name in {"transly-engine", "transly-engine.exe"}
    ]
    if not engine.is_file():
        report.fail(f"engine executable is missing at {engine}")
    if len(engines) != 1:
        report.fail(
            "expected exactly one engine executable, found: "
            + ", ".join(str(path.relative_to(bundle_root)) for path in engines)
        )
    elif engines[0].resolve() != engine.resolve():
        report.fail("engine executable is not at sidecar/transly-engine/transly-engine")

    for path in bundle_root.rglob("*"):
        if not path.is_file():
            continue
        name = path.name
        suffix = path.suffix.lower()
        if suffix in WEIGHT_SUFFIXES:
            report.fail(f"model weights are bundled: {path.relative_to(bundle_root)}")
        elif suffix == ".bin" and path.stat().st_size > 4 * 1024 * 1024:
            report.fail(f"possible model weights are bundled: {path.relative_to(bundle_root)}")
        if suffix in USER_DATA_SUFFIXES or name.endswith(USER_DATA_NAME_SUFFIXES):
            report.fail(f"user data is bundled: {path.relative_to(bundle_root)}")
        if name.lower() in SENSITIVE_NAMES or suffix in SENSITIVE_SUFFIXES:
            report.fail(f"credential or token file is bundled: {path.relative_to(bundle_root)}")
        if name in UPDATER_NAMES or suffix == ".sig":
            report.fail(f"updater artifact is bundled: {path.relative_to(bundle_root)}")
        if path.parent == resources and suffix in {".zip", ".tar", ".gz", ".dmg"}:
            report.fail(f"release/updater archive is inside resources: {name}")
        if suffix == ".py" and "sidecar" in path.parts:
            report.fail(f"Python source is packaged instead of a frozen engine: {path}")
    for directory in bundle_root.rglob("*"):
        if directory.is_dir() and directory.name.lower() in {"models", "weights", "updater"}:
            report.fail(f"forbidden directory in package: {directory.relative_to(bundle_root)}")


# The shipped weight is a gate, not a style preference. 0.1.17 packaged 345 MB
# of sidecar: a 154 MB browser-automation driver and 59 MiB of libraries that
# Tauri had dereferenced out of PyInstaller's symlinks. The ceiling sits just
# above the measured 162 MB, so growth is a decision someone makes; the driver
# and duplicate checks name the two causes directly, because a total alone says
# nothing about what to delete.
RESOURCE_BUDGET_BYTES = 200 * 1024 * 1024
# Under a megabyte, byte-identical files are ordinary (licenses, `__init__`,
# small fixtures) and hashing them all would cost more than it finds.
DUPLICATE_LIBRARY_MIN_BYTES = 1024 * 1024
BROWSER_AUTOMATION_DIRS = frozenset({"playwright"})


def _digest(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(4 * 1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def check_bundle_weight(
    resources: Path,
    report: Report,
    *,
    budget: int = RESOURCE_BUDGET_BYTES,
) -> int:
    """Measure what ships, and name a bundled driver or a duplicated library.

    Symlinks are skipped on both sides: a link is one copy on disk and is what
    the loader follows, so counting its target would report a duplicate that
    does not exist.
    """

    total = 0
    by_digest: dict[str, list[Path]] = {}
    for directory in resources.rglob("*"):
        if directory.is_dir() and directory.name in BROWSER_AUTOMATION_DIRS:
            report.fail(
                "a browser-automation driver is bundled at "
                f"{directory.relative_to(resources)}; the renderer drives the "
                "installed Chrome/Edge instead"
            )
    for path in resources.rglob("*"):
        if path.is_symlink() or not path.is_file():
            continue
        size = path.stat().st_size
        total += size
        if size >= DUPLICATE_LIBRARY_MIN_BYTES:
            by_digest.setdefault(_digest(path), []).append(path)
    for paths in by_digest.values():
        if len(paths) < 2:
            continue
        names = ", ".join(str(path.relative_to(resources)) for path in sorted(paths))
        report.fail(f"the same file is packaged {len(paths)} times: {names}")
    if total > budget:
        report.fail(
            f"packaged resources are {total / (1024 * 1024):.0f} MiB, above the "
            f"{budget / (1024 * 1024):.0f} MiB ceiling; remove weight or raise the "
            "ceiling in the same change with the reason"
        )
    else:
        report.note(f"packaged resources are {total / (1024 * 1024):.0f} MiB, within budget")
    return total


def check_manifest(
    resources: Path,
    repo_root: Path,
    report: Report,
    *,
    expected_commit: str | None = None,
) -> dict | None:
    try:
        document = read_manifest(resources)
    except AuditError as error:
        report.fail(str(error))
        return None
    platform_name, arch = _host_names()
    required = {
        "product": str,
        "version": str,
        "build_id": str,
        "profile": str,
        "platform": str,
        "arch": str,
        "source_commit": str,
        "source_dirty": bool,
        "minimum_os": str,
        "minimum_os_measured": str,
        "protocol_version": int,
        "data_schema_version": int,
        "readable_schema_min": int,
        "readable_schema_max": int,
        "engine_version": str,
        # A release package ships no llama.cpp runtime (issue #121), so the
        # packaged manifest carries null here; the smoke profile carries a build.
        "llama_build": (str, type(None)),
        "backend_names": list,
    }
    for field, kind in required.items():
        value = document.get(field)
        if not isinstance(value, kind) or (kind is not bool and isinstance(value, bool)):
            report.fail(f"build-manifest field {field!r} is missing or has the wrong type")
    report.require(document.get("product") == "Transly", "build-manifest product is not Transly")
    report.require(_semver(document.get("version")), "build-manifest version is not SemVer")
    report.require(
        document.get("profile") in {"smoke", "release"},
        f"build-manifest profile {document.get('profile')!r} is not smoke or release",
    )
    commit = document.get("source_commit")
    build_id = document.get("build_id")
    if not isinstance(commit, str) or not re.fullmatch(r"[0-9a-f]{40}", commit):
        report.fail("build-manifest source_commit is not a full 40-character git commit")
    report.require(
        document.get("source_dirty") is False,
        "build-manifest source_dirty is true; a package built from a dirty checkout "
        "is not audit evidence",
    )
    if not isinstance(build_id, str) or not re.fullmatch(
        r"[0-9a-f]{12}-[a-z]+-\d{8}T\d{6}Z", build_id
    ):
        report.fail(
            f"build-manifest build_id {build_id!r} is not '<commit>-<profile>-<UTC build stamp>'"
        )
    elif isinstance(commit, str) and not build_id.startswith(commit[:12]):
        report.fail("build-manifest build_id does not name its source_commit")
    if isinstance(commit, str):
        if not expected_commit:
            report.fail(
                "cannot bind the package to source: pass --expect-commit or run the audit "
                "inside the checkout it builds from"
            )
        elif not (commit.startswith(expected_commit) or expected_commit.startswith(commit)):
            report.fail(
                f"package was built from {commit}, not the reviewed commit {expected_commit}; "
                "rebuild before treating this audit as evidence"
            )
    report.require(
        document.get("protocol_version") == PROTOCOL_VERSION,
        f"build-manifest protocol_version {document.get('protocol_version')!r} "
        f"!= supported {PROTOCOL_VERSION}",
    )
    report.require(
        document.get("platform") == platform_name,
        f"build-manifest platform {document.get('platform')!r} != host {platform_name!r}",
    )
    report.require(
        document.get("arch") == arch,
        f"build-manifest arch {document.get('arch')!r} != host {arch!r}",
    )
    install = INSTALL_PATHS.get(platform_name, "")
    data = DATA_ROOTS.get(platform_name, "")
    report.require(
        build.install_data_separated(install, data),
        f"install path {install!r} and data root {data!r} for {platform_name!r} "
        "are not separate; a manual replacement would wipe user data",
    )
    schema = document.get("data_schema_version")
    low = document.get("readable_schema_min")
    high = document.get("readable_schema_max")
    report.require(
        all(isinstance(value, int) and value >= 1 for value in (schema, low, high))
        and low <= schema <= high,
        "build-manifest schema versions are inconsistent",
    )
    try:
        store_schema = build.data_schema_version(repo_root)
    except build.BuildError as error:
        report.fail(f"cannot derive the store schema this package updates: {error}")
    else:
        report.require(
            schema == store_schema,
            f"build-manifest data_schema_version {schema!r} != store schema "
            f"{store_schema} for this checkout; an updater would refuse it",
        )
    if re.search(r'"(?:/[A-Za-z]|[A-Za-z]:\\\\)', json.dumps(document, ensure_ascii=False)):
        report.fail("build-manifest contains a local absolute path")
    floor = MINIMUM_OS_SCHEMA[platform_name]
    minimum = document.get("minimum_os")
    report.require(
        minimum == floor,
        f"build-manifest minimum_os {minimum!r} is outside the declared schema "
        f"({floor!r} for {platform_name})",
    )
    measured = document.get("minimum_os_measured")
    if not isinstance(measured, str) or not re.fullmatch(r"\d+\.\d+(?:\.\d+)?", measured):
        report.fail("build-manifest minimum_os_measured is not a dotted version")
    elif isinstance(minimum, str) and _version_key(measured) < _version_key(minimum):
        report.fail(
            f"build-manifest minimum_os_measured {measured} is below the declared floor {minimum}"
        )
    elif _version_key(measured) > _version_key(floor):
        report.note(
            f"staged runtime needs {measured}; this package does not claim the "
            f"{floor} floor and is not macOS {floor} install evidence"
        )
    return document


def check_config(repo_root: Path, report: Report) -> None:
    config_path = repo_root / "src-tauri" / "tauri.conf.json"
    if not config_path.is_file():
        report.note("Tauri config not found; skipping build-config inspection")
        return
    config = json.loads(config_path.read_text(encoding="utf-8"))
    bundle = config.get("bundle", {})
    if bundle.get("externalBin"):
        report.fail("tauri.conf.json declares bundle.externalBin; the onedir engine must be resources")
    if bundle.get("createUpdaterArtifacts") is not False:
        report.fail("tauri.conf.json must set bundle.createUpdaterArtifacts=false")
    if config.get("plugins", {}).get("updater"):
        report.fail("tauri.conf.json registers the updater plugin")
    resources = bundle.get("resources")
    if not isinstance(resources, dict) or "../build/desktop-resources/" not in resources:
        report.fail("tauri.conf.json does not map build/desktop-resources into resources")
    if "dmg" in bundle.get("targets", []) or "updater" in bundle.get("targets", []):
        report.fail("tauri.conf.json targets a dmg or updater bundle")
    for name in ("tauri.macos.conf.json", "tauri.windows.conf.json"):
        path = repo_root / "src-tauri" / name
        if not path.is_file():
            continue
        override = json.loads(path.read_text(encoding="utf-8"))
        bundle_override = override.get("bundle", {})
        if bundle_override.get("externalBin"):
            report.fail(f"{name} declares bundle.externalBin")
        if bundle_override.get("createUpdaterArtifacts"):
            report.fail(f"{name} enables updater artifacts")
        macos = bundle_override.get("macOS", {})
        if "macOS" in bundle_override:
            if macos.get("hardenedRuntime") is not False:
                report.fail(f"{name} must disable Hardened Runtime for an ad-hoc build")
            if macos.get("signingIdentity") != "-":
                report.fail(f"{name} must use ad-hoc signing identity '-'")
            if not macos.get("infoPlist"):
                report.fail(f"{name} declares no Info.plist with capture usage descriptions")
        windows = bundle_override.get("windows", {})
        if "windows" in bundle_override:
            if windows.get("certificateThumbprint") or windows.get("signCommand"):
                report.fail(f"{name} configures Windows code signing")
            if windows.get("nsis", {}).get("installMode") != "currentUser":
                report.fail(f"{name} does not select the NSIS currentUser install mode")
        if "dmg" in bundle_override.get("targets", []) or "updater" in bundle_override.get("targets", []):
            report.fail(f"{name} targets a dmg or updater bundle")
    capabilities = repo_root / "src-tauri" / "capabilities"
    for path in capabilities.glob("*.json"):
        document = json.loads(path.read_text(encoding="utf-8"))
        for permission in document.get("permissions", []):
            if isinstance(permission, str) and permission.split(":")[0] in {
                "shell",
                "fs",
                "http",
                "updater",
                "process",
            }:
                report.fail(f"capability {path.name} grants {permission}")
        for window in document.get("windows", []):
            if isinstance(window, str) and window not in CAPABILITY_WINDOWS:
                report.fail(f"capability {path.name} targets unexpected window {window}")


def verify_bundle_signature(package: Path, report: Report) -> None:
    """An ad-hoc signature still has to verify; nothing here can prove a release identity."""
    if sys.platform != "darwin" or not package.name.endswith(".app"):
        return
    result = subprocess.run(
        ["codesign", "--verify", "--deep", "--strict", str(package)],
        capture_output=True,
        text=True,
    )
    report.require(
        result.returncode == 0,
        "app bundle signature does not verify: " + (result.stderr.strip() or "codesign failed"),
    )


def check_resources(
    package: Path,
    repo_root: Path,
    report: Report,
    *,
    expected_commit: str | None = None,
) -> dict | None:
    package = package.resolve()
    bundle_plist = None
    if package.name.endswith(".app"):
        info = package / "Contents" / "Info.plist"
        report.require(info.is_file(), "app bundle has no Info.plist")
        if info.is_file():
            try:
                plist = plistlib.loads(info.read_bytes())
            except Exception as error:  # plist is untrusted package data
                report.fail(f"Info.plist is not a valid property list: {error}")
                plist = {}
            bundle_plist = plist
            for key in (
                "NSScreenCaptureUsageDescription",
                "NSMicrophoneUsageDescription",
                "NSAudioCaptureUsageDescription",
            ):
                report.require(key in plist, f"Info.plist is missing {key}")
            executable_name = plist.get("CFBundleExecutable")
            safe_name = isinstance(executable_name, str) and bool(executable_name) and Path(executable_name).name == executable_name
            report.require(safe_name, "Info.plist has no safe CFBundleExecutable")
            launcher = package / "Contents" / "MacOS" / (executable_name if safe_name else "missing-launcher")
            report.require(launcher.is_file(), "app bundle has no declared native launcher")
            _, host_arch = _host_names()
            if launcher.is_file():
                report.require(
                    host_arch in native_architectures(launcher),
                    f"app launcher is not built for {host_arch}",
                )
    resources = resolve_resource_dir(package)
    engine = engine_executable(resources)
    report.require(engine.is_file(), f"engine executable is missing at {engine}")
    if engine.is_file():
        report.require(macho_or_pe(engine), "engine executable is not a native binary")
        _, host_arch = _host_names()
        report.require(
            host_arch in native_architectures(engine),
            f"engine executable is not built for {host_arch}",
        )
        engine_dir = engine.parent
        internal = engine_dir / "_internal"
        report.require(internal.is_dir(), "engine onedir has no _internal directory")
        if internal.is_dir():
            report.require(
                (internal / "base_library.zip").is_file(),
                "engine _internal is missing base_library.zip",
            )
            if sys.platform == "win32":
                has_python = (internal / "python312.dll").is_file()
            else:
                has_python = (internal / "Python.framework").is_dir() or any(internal.glob("libpython*"))
            report.require(has_python, "engine _internal has no frozen Python runtime")
            report.require(
                any(internal.iterdir()),
                "engine _internal is empty",
            )
    document = check_manifest(resources, repo_root, report, expected_commit=expected_commit)
    if document is not None:
        check_runtime(resources, document, report)
        measured = document.get("minimum_os_measured")
        if bundle_plist is not None and isinstance(measured, str):
            declared = bundle_plist.get("LSMinimumSystemVersion")
            if isinstance(declared, str):
                report.require(
                    _version_key(declared) >= _version_key(measured),
                    f"Info.plist claims macOS {declared} but the staged runtime needs {measured}",
                )
        if sys.platform == "darwin":
            actual = [
                minimum
                for path in resolve_bundle_root(package, resources).rglob("*")
                if path.is_file()
                for minimum in [macho_minimum_os(path)]
                if minimum
            ]
            actual_min = max(actual, key=_version_key) if actual else None
            report.require(
                actual_min is None
                or not isinstance(measured, str)
                or _version_key(measured) >= _version_key(actual_min),
                f"build-manifest minimum_os_measured {measured!r} understates staged Mach-O "
                f"minimum {actual_min!r}",
            )
    verify_bundle_signature(package, report)
    check_forbidden(resolve_bundle_root(package, resources), resources, report)
    check_bundle_weight(resources, report)
    check_config(repo_root, report)
    return resources


def resolve_bundle_root(package: Path, resources: Path) -> Path:
    package = package.resolve()
    if package.name.endswith(".app"):
        return package
    if package.name == "Resources" and package.parent.name == "Contents":
        return package.parent.parent
    return resources


# ---------------------------------------------------------------------------
# Protocol probe
# ---------------------------------------------------------------------------


def uuid7() -> str:
    milliseconds = time.time_ns() // 1_000_000
    value = (milliseconds & ((1 << 48) - 1)) << 80
    value |= 0x7 << 76
    value |= random.getrandbits(12) << 64
    value |= 0b10 << 62
    value |= random.getrandbits(62)
    return f"{value:032x}"[:8] + "-" + f"{value:032x}"[8:12] + "-" + f"{value:032x}"[12:16] + "-" + f"{value:032x}"[16:20] + "-" + f"{value:032x}"[20:]


def clean_environment() -> dict[str, str]:
    env = {
        "PATH": "",
        "PYTHONNOUSERSITE": "1",
        "LANG": "C.UTF-8",
    }
    # Build environments must not satisfy a missing bundle dependency.
    for key in (
        "PYTHONPATH",
        "PYTHONHOME",
        "PYTHONSTARTUP",
        "VIRTUAL_ENV",
        "DYLD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "LD_LIBRARY_PATH",
    ):
        env.pop(key, None)
    if sys.platform == "win32":
        for key in ("SystemRoot", "TEMP", "TMP", "USERPROFILE"):
            if key in os.environ:
                env[key] = os.environ[key]
        env["PATH"] = ""
    else:
        env["HOME"] = tempfile.gettempdir()
    return env


def windows_process_tree(pid: int) -> list[str]:
    """Descendants of a Windows engine, including children orphaned by its exit.

    Windows keeps the creator's PID in ``ParentProcessId`` after the parent
    exits, so one CIM query plus a transitive walk covers a child that outlives
    the engine. ``tasklist`` on the original PID alone would miss it.
    """
    script = (
        f"$root = {int(pid)}; "
        "$procs = Get-CimInstance Win32_Process | "
        "Select-Object ProcessId, ParentProcessId, Name; "
        "$ids = New-Object System.Collections.Generic.HashSet[int]; [void]$ids.Add($root); "
        "do { $added = $false; "
        "foreach ($p in $procs) { "
        "if ($ids.Contains([int]$p.ParentProcessId) -and "
        "-not $ids.Contains([int]$p.ProcessId)) { "
        "[void]$ids.Add([int]$p.ProcessId); $added = $true } } } while ($added); "
        "$procs | Where-Object { $ids.Contains([int]$_.ProcessId) } | "
        'ForEach-Object { "$($_.ProcessId) $($_.ParentProcessId) $($_.Name)" }'
    )
    result = subprocess.run(
        ["powershell", "-NoProfile", "-NonInteractive", "-Command", script],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        return [f"process tree query failed: {result.stderr.strip() or result.stdout.strip()}"]
    return [line.strip() for line in result.stdout.splitlines() if line.strip()]


def process_group_members(pid: int) -> list[str]:
    """Every process still owned by an engine generation.

    POSIX uses the engine's own process group; Windows walks the process tree
    because a Job object is not observable from outside the app.
    """
    if sys.platform == "win32":
        if not pid:
            return []
        return windows_process_tree(pid)
    result = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,command="],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        return []
    members = []
    for line in result.stdout.splitlines():
        parts = line.split(None, 3)
        if len(parts) >= 3 and parts[2] == str(pid):
            members.append(line.strip())
    return members


class EngineProcess:
    def __init__(self, executable: Path, cwd: Path, *, pdf_workspace: Path | None = None) -> None:
        self.executable = executable
        self.cwd = cwd
        self.lines: queue.Queue[bytes | None] = queue.Queue()
        self.stderr: list[str] = []
        command = [str(executable)]
        env = clean_environment()
        if pdf_workspace is not None:
            env["TRANSLY_WORKSPACE"] = str(pdf_workspace)
            command.extend(["--test-fixtures", str(pdf_workspace)])
        options = {
            "cwd": str(cwd),
            "stdin": subprocess.PIPE,
            "stdout": subprocess.PIPE,
            "stderr": subprocess.PIPE,
            "env": env,
        }
        if sys.platform == "win32":
            options["creationflags"] = 0x08000200  # CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        else:
            options["start_new_session"] = True
        try:
            self.process = subprocess.Popen(command, **options)
        except OSError as error:
            raise AuditError(f"cannot launch bundled engine: {error}") from error
        self.generation = 1
        self.session_nonce = uuid7()
        self._stdout_thread = threading.Thread(target=self._read_stdout, daemon=True)
        self._stderr_thread = threading.Thread(target=self._read_stderr, daemon=True)
        self._stdout_thread.start()
        self._stderr_thread.start()

    def _read_stdout(self) -> None:
        assert self.process.stdout is not None
        for line in iter(self.process.stdout.readline, b""):
            self.lines.put(line)
        self.lines.put(None)

    def _read_stderr(self) -> None:
        assert self.process.stderr is not None
        for line in iter(self.process.stderr.readline, b""):
            if sum(len(item) for item in self.stderr) < 65536:
                self.stderr.append(line.decode("utf-8", "replace").rstrip())

    def send(self, frame: dict) -> None:
        if self.process.stdin is None:
            raise AuditError("engine stdin is closed")
        payload = json.dumps(frame, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        if len(payload) > MAX_FRAME_BYTES:
            raise AuditError("audit frame exceeds 1 MiB")
        try:
            self.process.stdin.write(payload + b"\n")
            self.process.stdin.flush()
        except (BrokenPipeError, OSError) as error:
            raise AuditError(f"engine stdin closed: {error}") from error

    def receive(self, deadline: float) -> dict:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise AuditError("engine response timed out")
        try:
            line = self.lines.get(timeout=remaining)
        except queue.Empty as error:
            raise AuditError("engine response timed out") from error
        if line is None:
            raise AuditError(
                "engine stdout closed unexpectedly; stderr=" + " | ".join(self.stderr[-5:])
            )
        try:
            frame = json.loads(line.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise AuditError(f"engine wrote a non-protocol line: {line!r}") from error
        if not isinstance(frame, dict):
            raise AuditError("engine wrote a non-object frame")
        return frame

    def request(self, method: str, params: dict, timeout: float) -> dict:
        request_id = uuid7()
        frame = {
            "v": PROTOCOL_VERSION,
            "kind": "request",
            "request_id": request_id,
            "engine_generation": self.generation,
            "method": method,
            "params": params,
        }
        self.send(frame)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            response = self.receive(deadline)
            if response.get("request_id") == request_id:
                return response
        raise AuditError(f"{method} response timed out")

    def hello(self) -> None:
        response = self.request(
            "engine.hello",
            {
                "protocol_version": PROTOCOL_VERSION,
                "session_nonce": self.session_nonce,
                "engine_generation": self.generation,
                "data_endpoint": "stdio",
            },
            15,
        )
        self.assert_state(response, "ready", "engine.hello")

    def ping(self) -> str:
        response = self.request("engine.ping", {}, 2)
        return self.assert_state(response, None, "engine.ping")

    def assert_state(self, response: dict, expected: str | None, method: str) -> str:
        if response.get("kind") != "response":
            raise AuditError(f"{method} returned {response.get('kind')!r}, not response")
        if response.get("engine_generation") != self.generation:
            raise AuditError(f"{method} returned a stale generation")
        result = response.get("result")
        if not isinstance(result, dict) or not isinstance(result.get("state"), str):
            raise AuditError(f"{method} returned no engine state: {response!r}")
        state = result["state"]
        if expected is not None and state != expected:
            raise AuditError(f"{method} state {state!r} != {expected!r}")
        if state not in {"ready", "busy", "stopping"}:
            raise AuditError(f"{method} returned unknown state {state!r}")
        return state

    def shutdown(self, deadline_ms: int = 3000) -> None:
        response = self.request("engine.shutdown", {"deadline_ms": deadline_ms}, 5)
        if response.get("kind") != "response":
            raise AuditError("engine.shutdown returned no response")
        result = response.get("result")
        if not isinstance(result, dict) or result.get("accepted") is not True:
            raise AuditError(f"engine.shutdown was not accepted: {response!r}")

    def wait(self, timeout: float) -> int:
        try:
            return self.process.wait(timeout=timeout)
        except subprocess.TimeoutExpired as error:
            raise AuditError("engine did not exit within its shutdown deadline") from error

    def close(self) -> None:
        # Terminate before closing pipes: closing a pipe whose reader thread sits
        # in ``readline`` blocks on the buffered reader lock, so a still-running
        # engine would deadlock the audit instead of reporting it.
        if self.process.poll() is None:
            if sys.platform == "win32":
                subprocess.run(
                    ["taskkill", "/PID", str(self.process.pid), "/T", "/F"],
                    capture_output=True,
                )
            else:
                try:
                    os.killpg(self.process.pid, signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    # The process group already dissolved (the engine exited on
                    # its own between ``poll`` and the signal). There is nothing
                    # left to kill; ``wait`` below reaps the process.
                    pass
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                pass
        for thread in (self._stdout_thread, self._stderr_thread):
            thread.join(timeout=1.0)
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            try:
                if stream is not None:
                    stream.close()
            except OSError:
                pass


def no_foreign_python(pid: int, report: Report) -> None:
    members = process_group_members(pid)
    for member in members:
        lowered = member.lower()
        if "python" in lowered and "transly-engine" not in lowered:
            report.fail(f"system Python is in the engine process tree: {member}")
    report.note(f"engine process {pid}: {len(members)} process(es)")


def check_handshake(resources: Path, report: Report) -> None:
    engine = engine_executable(resources)
    if not engine.is_file():
        report.fail("cannot handshake: engine executable is missing")
        return
    if not macho_or_pe(engine):
        report.fail("cannot handshake: engine executable is not a native binary")
        return
    probe = EngineProcess(engine, engine.parent)
    try:
        probe.hello()
        state = probe.ping()
        report.note(f"engine.hello and engine.ping succeeded (state={state})")
        no_foreign_python(probe.process.pid, report)
        for line in probe.stderr:
            if "Traceback" in line:
                report.fail("engine wrote a traceback to stderr")
    except AuditError as error:
        report.fail(f"handshake failed: {error}")
    finally:
        if probe.process.poll() is None:
            try:
                probe.shutdown()
            except AuditError:
                pass
        probe.close()


def check_pdf_export(path: Path, translation: str) -> None:
    try:
        from pypdf import PdfReader
        from pypdf.errors import PyPdfError
    except ImportError as error:
        raise AuditError("run the PDF audit with the packager's .venv-build Python") from error

    try:
        with path.open("rb") as stream:
            reader = PdfReader(stream, strict=True)
            if len(reader.pages) != 1 or translation not in reader.pages[0].extract_text():
                raise AuditError(f"{path}: expected one page with the fixture translation")
    except PyPdfError as error:
        raise AuditError(f"cannot reopen {path}: {error}") from error


def check_pdf(resources: Path, repo_root: Path, report: Report) -> None:
    """Use real PDF libraries with fixture OCR and translations, never model downloads."""
    engine = engine_executable(resources)
    if not engine.is_file() or not macho_or_pe(engine):
        report.fail("pdf: missing or non-native bundled engine")
        return
    fixtures = repo_root.resolve() / "engine" / "tests" / "pdf" / "fixtures"
    contracts = json.loads((repo_root / "contracts" / "fixtures.json").read_text(encoding="utf-8"))
    request = next(item["value"] for item in contracts["fixtures"] if item["name"] == "engine_request")
    params = request["params"]
    params["options"]["output_format"] = "none"
    params["unit"].update(stage="render_pages", payload={})
    with tempfile.TemporaryDirectory(prefix="transly-pdf-") as directory:
        workspace = Path(directory)
        probe = EngineProcess(engine, engine.parent, pdf_workspace=workspace)
        try:
            probe.hello()
            for filename, page_class, block in (
                ("born-digital.pdf", "born_digital", "line"),
                ("scanned.pdf", "scanned", "ocr"),
            ):
                job_id = uuid7()
                translation = "Translated."
                params["job_id"] = job_id
                manifest = {
                    "pdf_path": str(fixtures / filename),
                    "translations": {f"pdf:page:0:{block}:0": translation},
                }
                (workspace / f"pdf-{job_id}.json").write_text(json.dumps(manifest), encoding="utf-8")
                frame = probe.request("engine.run", params, timeout=60)
                if frame.get("kind") != "response":
                    raise AuditError(f"{filename}: render_pages returned {frame!r}")
                result = workspace / f"render_pages-{job_id}.json"
                payload = json.loads(result.read_text(encoding="utf-8"))
                page, = payload["pages"]
                if payload["warnings"]:
                    raise AuditError(f"{filename}: render_pages warnings: {payload['warnings']}")
                if page["page_class"] != page_class or not page["text_blocks"]:
                    raise AuditError(f"{filename}: expected one readable {page_class} page")
                if not Path(page["rendered_image"]).is_file():
                    raise AuditError(f"{filename}: missing rendered image")
                exported = workspace / f"pdf-{job_id}" / "translated.pdf"
                check_pdf_export(exported, translation)
                report.note(f"pdf: rendered, exported and reopened {filename}")
            probe.shutdown()
            report.require(probe.wait(SHUTDOWN_OBSERVATION) == 0, "pdf: engine exit failed")
        except (AuditError, OSError, ValueError, KeyError, TypeError) as error:
            report.fail(f"pdf: {error}")
        finally:
            probe.close()


def check_exit(resources: Path, report: Report) -> None:
    engine = engine_executable(resources)
    if not engine.is_file():
        report.fail("cannot verify exit: engine executable is missing")
        return
    if not macho_or_pe(engine):
        report.fail("cannot verify exit: engine executable is not a native binary")
        return
    probe = EngineProcess(engine, engine.parent)
    pid = probe.process.pid
    try:
        probe.hello()
        started = time.monotonic()
        probe.shutdown(int(SHUTDOWN_DEADLINE * 1000))
        code = probe.wait(SHUTDOWN_OBSERVATION)
        elapsed = time.monotonic() - started
        report.require(code == 0, f"engine.shutdown exited with {code}, expected 0")
        report.require(
            elapsed <= SHUTDOWN_DEADLINE,
            f"engine exited {elapsed:.2f}s after engine.shutdown, above the "
            f"{SHUTDOWN_DEADLINE:.0f}s deadline the app requests",
        )
        time.sleep(0.2)
        members = process_group_members(pid)
        if members:
            report.fail(f"engine left {len(members)} owned process(es): {members}")
        else:
            report.note(f"engine shutdown left no owned process ({elapsed:.2f}s)")
    except AuditError as error:
        report.fail(f"shutdown verification failed: {error}")
    finally:
        probe.close()

    # EOF is the macOS parent-death path: no explicit shutdown frame, and the
    # contract gives the control thread 3s from EOF to process exit.
    eof = EngineProcess(engine, engine.parent)
    eof_pid = eof.process.pid
    try:
        eof.hello()
        assert eof.process.stdin is not None
        started = time.monotonic()
        eof.process.stdin.close()
        code = eof.wait(EOF_EXIT_OBSERVATION)
        elapsed = time.monotonic() - started
        report.require(code == 0, f"stdin EOF exited with {code}, expected 0")
        report.require(
            elapsed <= EOF_EXIT_DEADLINE,
            f"engine exited {elapsed:.2f}s after stdin EOF, above the "
            f"{EOF_EXIT_DEADLINE:.0f}s contract deadline",
        )
        time.sleep(0.2)
        members = process_group_members(eof_pid)
        if members:
            report.fail(f"stdin EOF left {len(members)} owned process(es): {members}")
        else:
            report.note(f"stdin EOF exited in {elapsed:.2f}s with no owned process")
    except AuditError as error:
        report.fail(f"EOF exit verification failed: {error}")
    finally:
        eof.close()


# ---------------------------------------------------------------------------
# T29 release checks: signing, zip round-trip, NSIS, notices/SBOM, compatibility,
# clean-install and the freeze step. These extend the T04 smoke auditor; there is
# no second auditor.
# ---------------------------------------------------------------------------


def codesign_flags(path: Path) -> str | None:
    """The codesign flags string, e.g. ``adhoc`` or ``adhoc,runtime``."""
    if sys.platform != "darwin":
        return None
    result = subprocess.run(
        ["codesign", "-d", "--verbose=4", str(path)], capture_output=True, text=True
    )
    output = f"{result.stdout or ''}\n{result.stderr or ''}"
    match = re.search(r"flags=0x[0-9a-f]+\(([^)]*)\)", output)
    return match.group(1) if match else None


def designated_requirement(path: Path) -> str | None:
    if sys.platform != "darwin":
        return None
    result = subprocess.run(
        ["codesign", "-d", "-r-", str(path)], capture_output=True, text=True
    )
    if result.returncode != 0:
        return None
    return result.stdout.strip()


def check_signing(package: Path, resources: Path, report: Report) -> None:
    """Nested signing and the stable designated requirement.

    macOS ad-hoc signing has no release identity; the check proves only that the
    full tree verifies, that no Hardened Runtime marker slipped in, and that the
    outer app and engine carry the fixed identifier requirement the manual
    replacement relies on.
    """
    if sys.platform != "darwin" or not package.name.endswith(".app"):
        report.note("signing: Windows packages are unsigned by design; nothing to verify")
        return
    result = subprocess.run(
        ["codesign", "--verify", "--deep", "--strict", "--verbose=2", str(package)],
        capture_output=True,
        text=True,
    )
    report.require(
        result.returncode == 0,
        "nested signature does not verify: " + (result.stderr.strip() or "codesign failed"),
    )
    engine = engine_executable(resources)
    for path in (package, engine):
        if not path.is_file():
            continue
        flags = codesign_flags(path)
        if flags is None:
            report.fail(f"{path.name} has no readable codesign flags")
            continue
        report.require(
            "runtime" not in flags.split(","),
            f"{path.name} carries the Hardened Runtime flag ({flags!r})",
        )
    dr = designated_requirement(package)
    report.require(dr is not None, "outer app has no designated requirement")
    if dr is not None:
        report.require(
            '"com.transly.app"' in dr and '"com.transly.app.engine"' not in dr,
            f"outer designated requirement {dr!r} is not the stable app identifier",
        )
    engine_dr = designated_requirement(engine)
    report.require(
        engine_dr is not None and '"com.transly.app.engine"' in engine_dr,
        "engine has no stable designated requirement",
    )


def manifest_digest(resources: Path) -> str:
    """SHA-256 of the package's build-manifest.json, the binding shared by the
    freeze record, the compatibility check and the zip round-trip."""
    path = resources / "build-manifest.json"
    if not path.is_file():
        return ""
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def _restored_identity(restored: Path) -> tuple[str, str, str, str] | None:
    """``(manifest digest, build id, source commit, DR)`` of a restored bundle."""
    resources = resolve_resource_dir(restored)
    digest = manifest_digest(resources)
    if not digest:
        return None
    try:
        document = read_manifest(resources)
    except AuditError:
        return None
    return (
        digest,
        str(document.get("build_id", "")),
        str(document.get("source_commit", "")),
        designated_requirement(restored) or "",
    )


def check_zip_roundtrip(
    package: Path, resources: Path, report: Report, artifact: Path | None
) -> None:
    """The signed ``.app`` zip round-trips without losing its signature or identity.

    A zip from another build must not satisfy this check: the expanded bundle's
    embedded manifest digest, build id, source commit and designated requirement
    are bound to the audited app, so a crafted manifest + foreign zip cannot
    freeze under ``all``. The success note is emitted only when the round-trip
    actually verified.
    """
    if sys.platform != "darwin" or not package.name.endswith(".app"):
        report.note("zip round-trip: Windows ships the NSIS installer, not a .app zip")
        return
    if artifact is None or not artifact.is_file():
        report.fail("zip round-trip needs the artifact zip (pass --artifact or --freeze)")
        return
    failures_before = len(report.failures)
    with tempfile.TemporaryDirectory() as directory:
        result = subprocess.run(
            ["ditto", "-x", "-k", str(artifact), directory], capture_output=True, text=True
        )
        if result.returncode != 0:
            report.fail("zip could not be expanded for the round-trip")
            return
        restored = Path(directory) / "Transly.app"
        if not restored.is_dir():
            report.fail("zip round-trip did not restore Transly.app")
            return
        audited = read_manifest(resources)
        identity = _restored_identity(restored)
        if identity is None:
            report.fail("zip round-trip: the restored bundle has no readable build manifest")
            return
        digest, build_id, commit, dr = identity
        report.require(
            digest == manifest_digest(resources),
            f"zip round-trip restored build {build_id!r}, not the audited "
            f"{audited.get('build_id')!r} (manifest digest differs)",
        )
        report.require(
            build_id == audited.get("build_id"),
            f"zip round-trip restored build {build_id!r}, not the audited {audited.get('build_id')!r}",
        )
        report.require(
            commit == audited.get("source_commit"),
            "zip round-trip restored a package from a different source commit",
        )
        audited_dr = designated_requirement(package)
        report.require(
            audited_dr is not None and dr == audited_dr,
            "zip round-trip restored a bundle with a different designated requirement",
        )
        verify_bundle_signature(restored, report)
        if len(report.failures) == failures_before:
            report.note(f"zip round-trip restored the audited bundle from {artifact.name}")


def check_nsis_peruser(repo_root: Path, report: Report) -> None:
    """The Windows installer must be per-user and unsigned.

    This is a config-only check: it reads ``tauri.windows.conf.json`` rather than
    a built installer, so ``all`` runs it on every host. A non-Windows host still
    verifies the config and records the NSIS runtime itself as NOT VERIFIED.
    """
    config_path = repo_root / "src-tauri" / "tauri.windows.conf.json"
    if not config_path.is_file():
        report.fail("tauri.windows.conf.json is missing")
        return
    config = json.loads(config_path.read_text(encoding="utf-8"))
    windows = config.get("bundle", {}).get("windows", {})
    report.require(
        windows.get("nsis", {}).get("installMode") == "currentUser",
        "tauri.windows.conf.json does not select the NSIS currentUser install mode",
    )
    report.require(
        not windows.get("certificateThumbprint") and not windows.get("signCommand"),
        "tauri.windows.conf.json configures Windows code signing",
    )
    if sys.platform != "win32":
        report.note(
            "nsis-peruser: config verified; the NSIS installer runtime is NOT VERIFIED "
            "on this host (needs a Windows host)"
        )


def _license_name(path: Path) -> str:
    lowered = path.name.lower()
    if lowered == "license" or lowered.startswith("license"):
        return path.name
    if lowered == "notice" or lowered.startswith("notice"):
        return path.name
    if lowered == "copying" or lowered.startswith("copying"):
        return path.name
    return ""


def _license_files(bundle_root: Path) -> dict[str, dict]:
    """Every license/notice/copying file in the bundle by relative path and digest."""
    result: dict[str, dict] = {}
    for path in sorted(bundle_root.rglob("*")):
        if not path.is_file() or not _license_name(path):
            continue
        rel = str(path.relative_to(bundle_root))
        result[rel] = {"path": rel, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
    return result


def _font_binaries(bundle_root: Path) -> list[Path]:
    return [
        path
        for path in bundle_root.rglob("*")
        if path.is_file() and path.suffix.lower() in {".otf", ".ttf", ".ttc"}
    ]


def _engine_license_bindings(bundle_root: Path, license_files: dict[str, dict]) -> list[dict]:
    """The third-party notices actually shipped inside the engine onedir."""
    internal = bundle_root / "Contents" / "Resources" / "sidecar" / "transly-engine" / "_internal"
    if not internal.is_dir():
        internal = bundle_root / "sidecar" / "transly-engine" / "_internal"
    bindings: list[dict] = []
    for dist in sorted(internal.glob("*.dist-info")):
        licenses = dist / "licenses"
        if not licenses.is_dir():
            continue
        for lic in sorted(licenses.iterdir()):
            if not lic.is_file():
                continue
            rel = str(lic.relative_to(bundle_root))
            if rel in license_files:
                bindings.append(license_files[rel])
    return bindings


def build_sbom(bundle_root: Path, manifest: dict) -> dict:
    """A minimal SPDX-shaped SBOM of the components actually packaged.

    Each component is bound to its exact license/notice file path and SHA-256;
    a generic ``LICENSE*`` name match no longer satisfies a component. A font
    component appears only when a font binary ships, and a backend only when its
    llama ``LICENSE`` exists, so the SBOM reflects the files present.
    """
    license_files = _license_files(bundle_root)
    components: list[dict] = []
    llama = bundle_root / "Contents" / "Resources" / "runtime" / "llama"
    if not llama.is_dir():
        llama = bundle_root / "runtime" / "llama"
    backends = sorted(path for path in llama.iterdir() if path.is_dir()) if llama.is_dir() else []
    for backend in backends:
        license_path = backend / "LICENSE"
        rel = str(license_path.relative_to(bundle_root))
        binding = license_files.get(rel)
        components.append(
            {
                "name": f"llama.cpp ({backend.name})",
                "license": "MIT (llama.cpp)",
                "license_files": [binding] if binding else [],
                "relationship": "runtime",
            }
        )
    components.append(
        {
            "name": "transly-engine (PyInstaller onedir)",
            "license": "Transly (proprietary); jsonschema and attrs under MIT",
            "license_files": _engine_license_bindings(bundle_root, license_files),
            "relationship": "sidecar",
        }
    )
    fonts = _font_binaries(bundle_root)
    if fonts:
        ofl = next(
            (path for path in sorted(bundle_root.rglob("OFL-1.1.txt")) if path.is_file()),
            None,
        )
        rel = str(ofl.relative_to(bundle_root)) if ofl else None
        components.append(
            {
                "name": "Source Han font (OFL-1.1)",
                "license": "OFL-1.1",
                "license_files": [license_files[rel]] if rel and rel in license_files else [],
                "relationship": "resource",
            }
        )
    return {
        "spdxVersion": "SPDX-2.3",
        "name": f"Transly {manifest.get('version', '?')} ({manifest.get('platform', '?')}-{manifest.get('arch', '?')})",
        "documentNamespace": f"https://transly.local/sbom/{manifest.get('build_id', 'unknown')}",
        "components": components,
        "notice_files": sorted(license_files),
    }


def check_notices_sbom(
    package: Path, resources: Path, report: Report, evidence_dir: Path | None
) -> None:
    """No undeclared GPL/nonfree FFmpeg, no weights/updater; record an SBOM."""
    bundle_root = resolve_bundle_root(package, resources)
    ffmpeg_hits: list[str] = []
    gpl_hits: list[str] = []
    for path in bundle_root.rglob("*"):
        if not path.is_file():
            continue
        lowered = path.name.lower()
        if lowered in FFMPEG_NAMES or lowered.startswith(FFMPEG_LIB_PREFIXES):
            ffmpeg_hits.append(str(path.relative_to(bundle_root)))
        if path.name in GPL_MARKERS:
            gpl_hits.append(str(path.relative_to(bundle_root)))
    report.require(
        not ffmpeg_hits,
        "package bundles FFmpeg or nonfree media libraries: " + ", ".join(ffmpeg_hits),
    )
    report.require(
        not gpl_hits,
        "package declares an undeclared GPL license: " + ", ".join(gpl_hits),
    )
    document = read_manifest(resources)
    sbom = build_sbom(bundle_root, document)
    for component in sbom["components"]:
        # A runtime (llama.cpp) or resource (font) component must carry its
        # exact license/notice file; the proprietary engine sidecar is not
        # required to ship a license for itself.
        if component["relationship"] in {"runtime", "resource"}:
            report.require(
                bool(component["license_files"]),
                f"{component['name']} has no license notice file bound in the package",
            )
    if evidence_dir is not None:
        evidence_dir.mkdir(parents=True, exist_ok=True)
        (evidence_dir / "sbom.spdx.json").write_text(
            json.dumps(sbom, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    report.note(
        f"notices/SBOM: {len(sbom['components'])} components, "
        f"{len(sbom['notice_files'])} notice files, no FFmpeg/GPL"
    )


def check_compatibility(
    package: Path,
    resources: Path,
    report: Report,
    artifact: Path | None,
    artifact_manifest: Path | None,
) -> None:
    """The external package-manifest is consistent and hashes to the artifact.

    The external manifest is also bound to the exact package build: its
    ``manifest_digest`` must equal the audited bundle's build-manifest digest, so
    a crafted manifest cannot point the artifact hash at a different build.
    """
    document = read_manifest(resources)
    if artifact_manifest is None or not artifact_manifest.is_file():
        report.fail("compatibility needs the external package-manifest.json")
        return
    failures_before = len(report.failures)
    try:
        external = json.loads(artifact_manifest.read_text(encoding="utf-8-sig"))
    except (json.JSONDecodeError, OSError) as error:
        report.fail(f"package-manifest.json is not readable: {error}")
        return
    for field in (
        "version",
        "platform",
        "arch",
        "source_commit",
        "build_id",
        "protocol_version",
        "data_schema_version",
    ):
        report.require(
            external.get(field) == document.get(field),
            f"package-manifest field {field!r} disagrees with the build manifest",
        )
    report.require(
        isinstance(external.get("manifest_digest"), str) and external["manifest_digest"],
        "package-manifest manifest_digest is missing",
    )
    report.require(
        external.get("manifest_digest") == manifest_digest(resources),
        "package-manifest manifest_digest does not match the audited build manifest",
    )
    report.require(
        isinstance(external.get("artifact_name"), str) and external["artifact_name"],
        "package-manifest artifact_name is missing",
    )
    report.require(
        isinstance(external.get("artifact_sha256"), str)
        and re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", external["artifact_sha256"]),
        "package-manifest artifact_sha256 is not a SHA-256",
    )
    if artifact is not None and artifact.is_file():
        digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
        recorded = external["artifact_sha256"].removeprefix("sha256:")
        report.require(
            digest == recorded,
            f"artifact SHA-256 {digest} does not match the manifest {recorded}",
        )
    if len(report.failures) == failures_before and artifact is not None and artifact.is_file():
        report.note(f"compatibility: {artifact.name} hashes to the recorded digest")


def check_clean_install(
    package: Path, resources: Path, report: Report, timeout: float = 30.0
) -> None:
    """Install into a clean location and launch without the dev tree.

    On macOS a clean copy under ``/private/tmp`` (never the symlinked ``/tmp``)
    with a fresh ``HOME`` proves the package starts from its own resources,
    performs the engine handshake and exits with no owned process left behind.
    On Windows the same proof launches the frozen engine from a clean copy with
    an empty ``PATH``, so a clean user without Python still reaches a handshake.
    """
    if sys.platform == "win32":
        check_clean_install_windows(package, resources, report, timeout)
        return
    if sys.platform != "darwin" or not package.name.endswith(".app"):
        report.note(
            "clean-install: NOT VERIFIED — the Windows clean-user (no-Python) "
            "launch needs a Windows host"
        )
        return
    executable_name = None
    info = package / "Contents" / "Info.plist"
    if info.is_file():
        plist = plistlib.loads(info.read_bytes())
        name = plist.get("CFBundleExecutable")
        if isinstance(name, str) and name and Path(name).name == name:
            executable_name = name
    if executable_name is None:
        report.fail("clean-install cannot resolve the app launcher name")
        return
    clean_root = Path(tempfile.mkdtemp(prefix="transly-clean-", dir="/private/tmp"))
    installed = clean_root / "Transly.app"
    shutil.copytree(package, installed, symlinks=True)
    home = clean_root / "home"
    home.mkdir()
    log_path = clean_root / "transly-clean.log"
    env = os.environ.copy()
    env["HOME"] = str(home)
    try:
        subprocess.run(
            ["open", "-n", "--stderr", str(log_path), "--stdout", str(clean_root / "out.log"), str(installed)],
            capture_output=True,
            text=True,
            env=env,
            timeout=20,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        report.fail(f"clean-install launch failed: {error}")
        shutil.rmtree(clean_root, ignore_errors=True)
        return
    launcher = installed / "Contents" / "MacOS" / executable_name
    ready = False
    stderr = ""
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if log_path.is_file():
            stderr = log_path.read_text(encoding="utf-8", errors="replace")
        if re.search(r"job_host_ready|job_host_skip", stderr):
            ready = True
            break
        time.sleep(0.25)
    report.require(ready, "clean-install: app did not report job_host_ready|skip")
    report.require(
        re.search(r"job_host_ready", stderr) is not None,
        "clean-install: engine handshake did not reach job_host_ready",
    )
    running = _pids_for(launcher)
    report.require(bool(running), "clean-install: app process did not start")
    # Quit and require no engine residue.
    try:
        subprocess.run(["osascript", "-e", 'quit app "Transly"'], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        pass
    until = time.monotonic() + 10.0
    while time.monotonic() < until and _pids_for(launcher):
        time.sleep(0.25)
    residual = process_group_residue()
    report.require(not residual, f"clean-install left engine residue: {residual}")
    report.note(f"clean-install: launched from {installed}, ready, no residue")
    shutil.rmtree(clean_root, ignore_errors=True)


def check_clean_install_windows(
    package: Path, resources: Path, report: Report, timeout: float = 30.0
) -> None:
    """The Windows clean-user proof: a clean onedir copy handshakes with no Python.

    A clean Windows user has no system Python on ``PATH``. This copies the frozen
    engine to a clean location, launches ``transly-engine.exe`` with an empty
    ``PATH`` and performs the same hello/ping/no-foreign-Python proof as
    ``check_handshake``, then shuts down cleanly.
    """
    engine = engine_executable(resources)
    if not engine.is_file():
        report.fail("clean-install (Windows): engine executable is missing")
        return
    if not macho_or_pe(engine):
        report.fail("clean-install (Windows): engine executable is not a native binary")
        return
    clean_root = Path(tempfile.mkdtemp(prefix="transly-clean-"))
    installed = clean_root / "transly-engine"
    try:
        shutil.copytree(engine.parent, installed, symlinks=True)
        probe = EngineProcess(installed / "transly-engine.exe", installed)
    except (OSError, AuditError) as error:
        report.fail(f"clean-install (Windows) failed to stage or launch: {error}")
        shutil.rmtree(clean_root, ignore_errors=True)
        return
    try:
        probe.hello()
        probe.ping()
        no_foreign_python(probe.process.pid, report)
        report.note("clean-install (Windows): frozen engine handshakes from a clean copy")
    except AuditError as error:
        report.fail(f"clean-install (Windows) handshake failed: {error}")
    finally:
        if probe.process.poll() is None:
            try:
                probe.shutdown()
            except AuditError:
                pass
        probe.close()
        shutil.rmtree(clean_root, ignore_errors=True)


def _expand_overwrite(overwrite_with: Path, destination: Path) -> Path:
    """Return the B bundle from a directory or a macOS zip."""
    if overwrite_with.is_dir():
        return overwrite_with
    if overwrite_with.suffix == ".zip":
        if sys.platform != "darwin":
            raise AuditError("overwrite-survival: a zip B package needs macOS ditto")
        result = subprocess.run(
            ["ditto", "-x", "-k", str(overwrite_with), str(destination)],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0:
            raise AuditError("overwrite-survival: could not expand the B zip")
        restored = destination / "Transly.app"
        if restored.is_dir():
            return restored
        for candidate in destination.rglob("*.app"):
            if candidate.is_dir():
                return candidate
    raise AuditError(f"overwrite-survival: {overwrite_with} is not a bundle or zip")


def check_overwrite_survival(
    package: Path,
    resources: Path,
    report: Report,
    overwrite_with: Path | None,
) -> None:
    """File-level seed-then-overwrite audit (acceptance 2b).

    Install/copy the audited package (A), seed Settings/glossary/history/Assets
    marker data into a separate data root, overwrite the install with B, and
    verify every marker survives while the install and data roots stay separate.
    Real TCC continuity is T28's live test; this proves only the file-level
    guarantee a manual replacement relies on.
    """
    if overwrite_with is None or not overwrite_with.exists():
        report.fail("overwrite-survival needs --overwrite-with (the B package or zip)")
        return
    platform_name, _ = _host_names()
    install_declared = INSTALL_PATHS.get(platform_name, "")
    data_declared = DATA_ROOTS.get(platform_name, "")
    report.require(
        build.install_data_separated(install_declared, data_declared),
        f"install path {install_declared!r} and data root {data_declared!r} are not separate",
    )
    markers: dict[str, bytes] = {
        "Settings.json": b'{"seed":"settings"}\n',
        "glossary.json": b'{"seed":"glossary"}\n',
        "history.json": b'{"seed":"history"}\n',
        "Assets/seed-marker.bin": b"asset-marker",
    }
    with tempfile.TemporaryDirectory(prefix="transly-overwrite-") as directory:
        root = Path(directory)
        install = root / "Transly.app"
        data = root / "data" / "com.transly.app"
        data.mkdir(parents=True)
        shutil.copytree(package, install, symlinks=True)
        for rel, content in markers.items():
            target = data / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        shutil.rmtree(install, ignore_errors=True)
        try:
            b_bundle = _expand_overwrite(overwrite_with, root / "expand")
            shutil.copytree(b_bundle, install, symlinks=True)
        except (OSError, AuditError) as error:
            report.fail(f"overwrite-survival: could not install B: {error}")
            return
        for rel, content in markers.items():
            target = data / rel
            if not target.is_file():
                report.fail(f"overwrite-survival: {rel} was removed by the replacement")
            elif target.read_bytes() != content:
                report.fail(f"overwrite-survival: {rel} was modified by the replacement")
        separated = (
            install.resolve() != data.resolve()
            and data.resolve() not in install.resolve().parents
            and install.resolve() not in data.resolve().parents
        )
        report.require(separated, "overwrite-survival: install and data roots are not separate")
        report.note(
            f"overwrite-survival: {len(markers)} marker file(s) survived the B overwrite; "
            "install and data roots are separate"
        )


def _pids_for(path: Path) -> list[str]:
    try:
        result = subprocess.run(
            ["pgrep", "-fl", str(path)], capture_output=True, text=True
        )
        return [line for line in result.stdout.splitlines() if line.strip()]
    except OSError:
        return []


def process_group_residue() -> list[str]:
    try:
        result = subprocess.run(
            ["pgrep", "-fl", "transly-engine"], capture_output=True, text=True
        )
    except OSError:
        return []
    return [
        line.strip()
        for line in result.stdout.splitlines()
        if line.strip() and "e2e-runner" not in line and "audit-package" not in line
    ]


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def parse_checks(value: str) -> list[str]:
    names = [item.strip() for item in value.split(",") if item.strip()]
    if not names:
        raise AuditError("--checks must name at least one of " + ",".join(CHECKS) + ",all")
    expanded: list[str] = []
    for name in names:
        if name == "all":
            expanded.extend(ALL_CHECKS)
        elif name == "smoke":
            expanded.extend(("resources", "handshake", "exit"))
        else:
            expanded.append(name)
    unknown = sorted(set(expanded) - set(CHECKS))
    if unknown:
        raise AuditError(f"unknown checks: {', '.join(unknown)}")
    return expanded


def git_head(repo_root: Path) -> str | None:
    try:
        result = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=repo_root,
            capture_output=True,
            text=True,
        )
    except OSError:
        return None
    commit = result.stdout.strip()
    return commit if result.returncode == 0 and re.fullmatch(r"[0-9a-f]{40}", commit) else None


def _relative(path: Path, repo_root: Path) -> str:
    try:
        return str(path.resolve().relative_to(repo_root.resolve()))
    except ValueError:
        return str(path)


def build_freeze_record(
    package: Path,
    resources: Path,
    repo_root: Path,
    *,
    artifact: Path | None,
    variant: str,
    evidence_dir: Path | None,
) -> dict:
    """One frozen A/B package record, consumed by T28/T30."""
    document = read_manifest(resources)
    platform_name, _ = _host_names()
    record: dict = {
        "variant": variant,
        "platform": document.get("platform"),
        "arch": document.get("arch"),
        "version": document.get("version"),
        "build_id": document.get("build_id"),
        "profile": document.get("profile"),
        "source_commit": document.get("source_commit"),
        "install_path": INSTALL_PATHS.get(document.get("platform", ""), "unknown"),
        "data_root": DATA_ROOTS.get(document.get("platform", ""), "unknown"),
        "manifest_digest": manifest_digest(resources),
    }
    if artifact is not None and artifact.is_file():
        record["artifact"] = _relative(artifact, repo_root)
        record["artifact_sha256"] = hashlib.sha256(artifact.read_bytes()).hexdigest()
    if sys.platform == "darwin":
        record["signing"] = {
            "ad_hoc": True,
            "hardened_runtime": False,
            "designated_requirement": designated_requirement(package),
            "engine_designated_requirement": designated_requirement(
                engine_executable(resources)
            ),
        }
    else:
        record["signing"] = {"ad_hoc": False, "note": "unsigned by design"}
    if evidence_dir is not None:
        record["evidence"] = _relative(evidence_dir, repo_root)
    return record


def freeze_package(
    frozen_path: Path,
    record: dict,
    *,
    source_commit: str,
) -> dict:
    """Merge a record into ``frozen-packages.json`` under ``<platform>-<arch>``."""
    key = f"{record['platform']}-{record['arch']}"
    if frozen_path.is_file():
        try:
            frozen = json.loads(frozen_path.read_text(encoding="utf-8"))
        except (json.JSONDecodeError, OSError):
            frozen = {}
    else:
        frozen = {}
    frozen["schema_version"] = 1
    frozen["source_commit"] = source_commit
    frozen["frozen_at"] = datetime.now(timezone.utc).isoformat().replace("+00:00", "") + "Z"
    frozen.setdefault("packages", {})
    entry = frozen["packages"].setdefault(key, {})
    if entry.get("status") == "not-verified":
        # Freezing a real package upgrades the platform from not-verified; drop
        # the stale reasons so a frozen entry never carries leftover NOT
        # VERIFIED text.
        entry["status"] = "frozen"
        entry.pop("reasons", None)
    entry["status"] = "frozen"
    entry["variants"] = {**entry.get("variants", {}), record["variant"]: record}
    return frozen


FROZEN_VARIANTS: tuple[str, ...] = ("A", "B")


def validate_frozen_manifest(frozen_path: Path, repo_root: Path) -> list[str]:
    """Validate that every frozen platform carries both A/B artifacts.

    Each variant must name a non-empty artifact whose SHA-256 matches both the
    record and the file on disk. Returns a list of human-readable failures
    (empty when the manifest is sound). T28/T30 consume only this manifest, so a
    dropped variant, a missing artifact or a hand-edited hash must be rejected
    before any permission/privacy evidence rides on it.
    """
    failures: list[str] = []
    if not frozen_path.is_file():
        return [f"{frozen_path} is missing"]
    try:
        document = json.loads(frozen_path.read_text(encoding="utf-8-sig"))
    except (json.JSONDecodeError, OSError) as error:
        return [f"{frozen_path} is not readable: {error}"]
    packages = document.get("packages") if isinstance(document, dict) else None
    if not isinstance(packages, dict) or not packages:
        return [f"{frozen_path} has no packages object"]
    for key, entry in packages.items():
        if not isinstance(entry, dict):
            failures.append(f"{key}: not an object")
            continue
        variants = entry.get("variants")
        if variants is None:
            if entry.get("status") == "frozen":
                failures.append(
                    f"{key}: frozen entry has no variants object; "
                    f"a freeze requires both {' and '.join(FROZEN_VARIANTS)}"
                )
            # A not-verified entry carries reasons, not frozen artifacts, so it
            # has nothing to validate.
            continue
        if not isinstance(variants, dict):
            failures.append(f"{key}: no variants object")
            continue
        missing = [variant for variant in FROZEN_VARIANTS if variant not in variants]
        if missing:
            failures.append(
                f"{key}: frozen entry is missing variant(s) {', '.join(missing)}; "
                f"a freeze requires both {' and '.join(FROZEN_VARIANTS)}"
            )
        unexpected = sorted(set(variants) - set(FROZEN_VARIANTS))
        if unexpected:
            failures.append(
                f"{key}: unexpected variant(s) {', '.join(unexpected)}; "
                f"only {' and '.join(FROZEN_VARIANTS)} are frozen"
            )
        for variant, record in variants.items():
            prefix = f"{key}/{variant}"
            if not isinstance(record, dict):
                failures.append(f"{prefix}: not an object")
                continue
            artifact = record.get("artifact")
            if not isinstance(artifact, str) or not artifact:
                failures.append(f"{prefix}: no artifact path")
                continue
            path = (repo_root / artifact).resolve()
            if not path.is_file():
                failures.append(f"{prefix}: artifact {artifact} does not exist")
                continue
            recorded = record.get("artifact_sha256")
            if not isinstance(recorded, str) or not re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", recorded):
                failures.append(f"{prefix}: artifact_sha256 is missing or malformed")
                continue
            actual = hashlib.sha256(path.read_bytes()).hexdigest()
            expected = recorded.removeprefix("sha256:")
            if actual != expected:
                failures.append(
                    f"{prefix}: artifact {artifact} hashes to {actual}, "
                    f"not the recorded {expected}"
                )
    return failures


def freeze_gate_failures(checks_run: list[str], audit_ok: bool, record: dict) -> list[str]:
    """The reasons a freeze must be refused (empty when the gate is satisfied).

    A freeze is only valid after the full ``all`` gate passes and the record
    carries a real artifact hash, so a partial ``--checks`` or a missing
    ``--artifact`` can never write a frozen record that T28/T30 would trust.
    """
    failures: list[str] = []
    if not audit_ok:
        failures.append("not frozen: the audit failed")
    missing_checks = sorted(set(ALL_CHECKS) - set(checks_run))
    if missing_checks:
        failures.append(
            "freeze requires the full 'all' gate; missing checks: " + ", ".join(missing_checks)
        )
    if "artifact" not in record or "artifact_sha256" not in record:
        failures.append(
            "freeze requires --artifact so the record carries a real artifact_sha256"
        )
    return failures


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", type=Path, help=".app bundle or staged resource dir")
    parser.add_argument("--checks", default="resources,handshake,exit")
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument(
        "--expect-commit",
        help="reviewed commit the package must have been built from (default: repo HEAD)",
    )
    parser.add_argument("--artifact", type=Path, help="release artifact (macOS zip / Windows installer)")
    parser.add_argument("--artifact-manifest", type=Path, help="external package-manifest.json")
    parser.add_argument("--freeze", type=Path, help="write/update frozen-packages.json")
    parser.add_argument(
        "--overwrite-with", type=Path, help="B package or zip for the overwrite-survival check"
    )
    parser.add_argument(
        "--validate-frozen", type=Path,
        help="validate a frozen-packages.json (both A and B artifacts exist and hash); "
        "exits non-zero on any mismatch, no other checks run",
    )
    parser.add_argument("--variant", choices=("A", "B"), default="A")
    parser.add_argument("--evidence", type=Path, help="write audit evidence under this directory")
    parser.add_argument("--json", action="store_true", help="emit the report as JSON")
    args = parser.parse_args(argv)

    if args.validate_frozen is not None:
        failures = validate_frozen_manifest(args.validate_frozen, args.repo_root)
        document = {
            "validate_frozen": str(args.validate_frozen),
            "ok": not failures,
            "failures": failures,
        }
        for failure in failures:
            print(f"FAIL: {failure}")
        print("validate-frozen-packages: " + ("ok" if not failures else "failed"))
        return 0 if not failures else 1

    if args.package is None:
        parser.error("--package is required unless --validate-frozen is given")
    report = Report()
    expected_commit = args.expect_commit or git_head(args.repo_root)
    evidence_dir = args.evidence.resolve() if args.evidence else None
    if evidence_dir is not None:
        evidence_dir.mkdir(parents=True, exist_ok=True)
    try:
        checks = parse_checks(args.checks)
        package = args.package
        if not package.exists():
            raise AuditError(f"package path does not exist: {package}")
        resources = resolve_resource_dir(package)
        if "resources" in checks:
            resources = (
                check_resources(
                    package, args.repo_root, report, expected_commit=expected_commit
                )
                or resources
            )
        if "handshake" in checks:
            check_handshake(resources, report)
        if "exit" in checks:
            check_exit(resources, report)
        if "signing" in checks:
            check_signing(package, resources, report)
        if "zip-roundtrip" in checks:
            check_zip_roundtrip(package, resources, report, args.artifact)
        if "nsis-peruser" in checks:
            check_nsis_peruser(args.repo_root, report)
        if "notices-sbom" in checks:
            check_notices_sbom(package, resources, report, evidence_dir)
        if "compatibility" in checks:
            check_compatibility(
                package, resources, report, args.artifact, args.artifact_manifest
            )
        if "clean-install" in checks:
            check_clean_install(package, resources, report)
        if "pdf" in checks:
            check_pdf(resources, args.repo_root, report)
        if "overwrite-survival" in checks:
            check_overwrite_survival(package, resources, report, args.overwrite_with)
    except AuditError as error:
        report.fail(str(error))
        checks = locals().get("checks", [])
    document = {
        "package": str(args.package),
        "checks": checks,
        "expected_commit": expected_commit,
        "ok": not report.failures,
        "failures": report.failures,
        "notes": report.notes,
    }
    if evidence_dir is not None:
        (evidence_dir / "audit-report.json").write_text(
            json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    if args.freeze is not None:
        resources = resolve_resource_dir(package)
        record = build_freeze_record(
            package,
            resources,
            args.repo_root,
            artifact=args.artifact,
            variant=args.variant,
            evidence_dir=evidence_dir,
        )
        gate_failures = freeze_gate_failures(checks, document["ok"], record)
        if gate_failures:
            document["frozen"] = {"error": "; ".join(gate_failures)}
        else:
            frozen = freeze_package(args.freeze, record, source_commit=expected_commit or "")
            args.freeze.parent.mkdir(parents=True, exist_ok=True)
            args.freeze.write_text(
                json.dumps(frozen, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
            )
            document["frozen"] = {
                "path": str(args.freeze),
                "platform_arch": f"{record['platform']}-{record['arch']}",
                "variant": args.variant,
            }
    if args.json:
        print(json.dumps(document, ensure_ascii=False, indent=2))
    else:
        for note in report.notes:
            print(f"note: {note}")
        for failure in report.failures:
            print(f"FAIL: {failure}")
        print("audit-package: " + ("ok" if document["ok"] else "failed"))
    return 0 if document["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
