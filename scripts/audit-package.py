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
import json
import os
import plistlib
import queue
import random
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path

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
USER_DATA_SUFFIXES = {".db", ".sqlite", ".sqlite3", "-wal", "-shm", "-journal"}
UPDATER_NAMES = {"latest.json", "update.json", "updater.json"}
CHECKS = ("resources", "handshake", "exit")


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


def native_architectures(path: Path) -> set[str]:
    if sys.platform == "darwin":
        result = subprocess.run(["lipo", "-archs", str(path)], capture_output=True, text=True)
        if result.returncode != 0:
            return set()
        names = {"arm64": "aarch64", "arm64e": "aarch64", "x86_64": "x86_64"}
        return {names[item] for item in result.stdout.split() if item in names}
    try:
        data = path.read_bytes()
    except OSError:
        return set()
    if data[:2] != b"MZ" or len(data) < 0x40:
        return set()
    offset = int.from_bytes(data[0x3C:0x40], "little")
    if len(data) < offset + 6 or data[offset : offset + 4] != b"PE\0\0":
        return set()
    machine = int.from_bytes(data[offset + 4 : offset + 6], "little")
    name = {0x8664: "x86_64", 0xAA64: "aarch64"}.get(machine)
    return {name} if name else set()


def _semver(value: object) -> bool:
    return isinstance(value, str) and bool(re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?", value))


MACHO_MAGICS = {
    b"\xcf\xfa\xed\xfe",
    b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf",
    b"\xfe\xed\xfa\xce",
    b"\xca\xfe\xba\xbe",
    b"\xca\xfe\xba\xbf",
}


def is_macho(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            return handle.read(4) in MACHO_MAGICS
    except OSError:
        return False


def macho_or_pe(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            header = handle.read(4)
    except OSError:
        return False
    return header in MACHO_MAGICS or header[:2] == b"MZ"


def _packed_version(value: int) -> str:
    return f"{value >> 16}.{(value >> 8) & 0xFF}.{value & 0xFF}"


def _thin_macho_minimum_os(data: bytes, offset: int) -> str | None:
    magic = data[offset : offset + 4]
    if magic == b"\xcf\xfa\xed\xfe":
        endian = "<"
    elif magic == b"\xfe\xed\xfa\xcf":
        endian = ">"
    else:
        return None
    if len(data) < offset + 32:
        return None
    ncmds = int.from_bytes(data[offset + 16 : offset + 20], "little" if endian == "<" else "big")
    cursor = offset + 32
    minimum = None
    for _ in range(ncmds):
        if len(data) < cursor + 8:
            break
        cmd = int.from_bytes(data[cursor : cursor + 4], "little" if endian == "<" else "big")
        cmdsize = int.from_bytes(data[cursor + 4 : cursor + 8], "little" if endian == "<" else "big")
        if cmdsize < 8:
            break
        if cmd == 0x32 and len(data) >= cursor + 16:
            minimum = _packed_version(
                int.from_bytes(data[cursor + 12 : cursor + 16], "little" if endian == "<" else "big")
            )
        elif cmd == 0x24 and len(data) >= cursor + 12:
            minimum = _packed_version(
                int.from_bytes(data[cursor + 8 : cursor + 12], "little" if endian == "<" else "big")
            )
        cursor += cmdsize
    return minimum


def macho_minimum_os(path: Path) -> str | None:
    """Highest minimum macOS version across a thin or universal Mach-O."""
    if not is_macho(path):
        return None
    try:
        data = path.read_bytes()
    except OSError:
        return None
    if len(data) < 8:
        return None
    minimums: list[str] = []
    if data[:4] in {b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf"}:
        wide = data[:4] == b"\xca\xfe\xba\xbf"
        count = int.from_bytes(data[4:8], "big")
        entry_size = 32 if wide else 20
        cursor = 8
        for _ in range(count):
            if len(data) < cursor + entry_size:
                break
            offset = int.from_bytes(
                data[cursor + 8 : cursor + (16 if wide else 12)], "big"
            )
            value = _thin_macho_minimum_os(data, offset)
            if value:
                minimums.append(value)
            cursor += entry_size
    else:
        value = _thin_macho_minimum_os(data, 0)
        if value:
            minimums.append(value)
    return max(minimums, key=_version_key) if minimums else None


def _version_key(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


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
    if not root.is_dir():
        report.fail("runtime/llama is missing from the package")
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
        notices = [
            path.name
            for path in directory.iterdir()
            if path.name.startswith(("LICENSE", "NOTICE", "AUTHORS"))
        ]
        if not notices:
            report.fail(f"runtime/llama/{directory.name} has no license notice")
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
        if (
            suffix in USER_DATA_SUFFIXES
            or name in {"transly.db"}
            or name.endswith(("-wal", "-shm", "-journal"))
        ):
            report.fail(f"user data is bundled: {path.relative_to(bundle_root)}")
        if name in UPDATER_NAMES or suffix == ".sig":
            report.fail(f"updater artifact is bundled: {path.relative_to(bundle_root)}")
        if path.parent == resources and suffix in {".zip", ".tar", ".gz", ".dmg"}:
            report.fail(f"release/updater archive is inside resources: {name}")
        if suffix == ".py" and "sidecar" in path.parts:
            report.fail(f"Python source is packaged instead of a frozen engine: {path}")
    for directory in bundle_root.rglob("*"):
        if directory.is_dir() and directory.name.lower() in {"models", "weights", "updater"}:
            report.fail(f"forbidden directory in package: {directory.relative_to(bundle_root)}")


def check_manifest(resources: Path, report: Report) -> dict | None:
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
        "platform": str,
        "arch": str,
        "minimum_os": str,
        "protocol_version": int,
        "data_schema_version": int,
        "readable_schema_min": int,
        "readable_schema_max": int,
        "engine_version": str,
        "llama_build": str,
        "backend_names": list,
    }
    for field, kind in required.items():
        value = document.get(field)
        if not isinstance(value, kind) or isinstance(value, bool):
            report.fail(f"build-manifest field {field!r} is missing or has the wrong type")
    report.require(document.get("product") == "Transly", "build-manifest product is not Transly")
    report.require(_semver(document.get("version")), "build-manifest version is not SemVer")
    report.require(bool(document.get("build_id")), "build-manifest build_id is empty")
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
    schema = document.get("data_schema_version")
    low = document.get("readable_schema_min")
    high = document.get("readable_schema_max")
    report.require(
        all(isinstance(value, int) and value >= 1 for value in (schema, low, high))
        and low <= schema <= high,
        "build-manifest schema versions are inconsistent",
    )
    if re.search(r'"(?:/[A-Za-z]|[A-Za-z]:\\\\)', json.dumps(document, ensure_ascii=False)):
        report.fail("build-manifest contains a local absolute path")
    floor = "13.0" if platform_name == "darwin" else "10.0.19045"
    minimum = document.get("minimum_os")
    if platform_name == "darwin" and isinstance(minimum, str) and _version_key(minimum) > _version_key(floor):
        report.note(
            f"package minimum_os is {minimum}, above the {floor} product floor; "
            "this is a host smoke package, not release evidence"
        )
    if platform_name == "darwin":
        requested = document.get("minimum_os_target") or floor
        if isinstance(minimum, str) and _version_key(minimum) > _version_key(str(requested)):
            report.note("manifest records the runtime's actual minimum OS instead of the floor")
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
            if isinstance(window, str) and window not in {"launcher", "main"}:
                report.fail(f"capability {path.name} targets unexpected window {window}")


def check_resources(package: Path, repo_root: Path, report: Report) -> dict | None:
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
            python_artifacts = list(internal.glob("libpython*")) + list(internal.glob("Python.framework"))
            report.require(bool(python_artifacts), "engine _internal has no frozen Python runtime")
            report.require(
                any(internal.iterdir()),
                "engine _internal is empty",
            )
    document = check_manifest(resources, report)
    if document is not None:
        check_runtime(resources, document, report)
        if bundle_plist is not None and isinstance(document.get("minimum_os"), str):
            declared = bundle_plist.get("LSMinimumSystemVersion")
            if isinstance(declared, str):
                report.require(
                    _version_key(declared) >= _version_key(document["minimum_os"]),
                    f"Info.plist claims macOS {declared} but the package needs "
                    f"{document['minimum_os']}",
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
            declared = document.get("minimum_os")
            report.require(
                actual_min is None
                or not isinstance(declared, str)
                or _version_key(declared) >= _version_key(actual_min),
                f"build-manifest minimum_os {declared!r} understates staged Mach-O minimum {actual_min!r}",
            )
    check_forbidden(resolve_bundle_root(package, resources), resources, report)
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


def process_group_members(pid: int) -> list[str]:
    if sys.platform == "win32":
        result = subprocess.run(
            ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"],
            capture_output=True,
            text=True,
        )
        text = result.stdout.strip()
        if not pid or not text or text.startswith("INFO:") or "No tasks" in text:
            return []
        return [text]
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
    def __init__(self, executable: Path, cwd: Path) -> None:
        self.executable = executable
        self.cwd = cwd
        self.lines: queue.Queue[bytes | None] = queue.Queue()
        self.stderr: list[str] = []
        options = {
            "cwd": str(cwd),
            "stdin": subprocess.PIPE,
            "stdout": subprocess.PIPE,
            "stderr": subprocess.PIPE,
            "env": clean_environment(),
        }
        if sys.platform == "win32":
            options["creationflags"] = 0x08000200  # CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        else:
            options["start_new_session"] = True
        try:
            self.process = subprocess.Popen([str(executable)], **options)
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

    def shutdown(self) -> None:
        response = self.request("engine.shutdown", {"deadline_ms": 3000}, 5)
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
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            try:
                if stream is not None:
                    stream.close()
            except OSError:
                pass
        if self.process.poll() is None:
            if sys.platform == "win32":
                subprocess.run(
                    ["taskkill", "/PID", str(self.process.pid), "/T", "/F"],
                    capture_output=True,
                )
            else:
                try:
                    os.killpg(self.process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                pass


def no_python_in_group(pid: int, report: Report) -> None:
    members = process_group_members(pid)
    for member in members:
        lowered = member.lower()
        if "python" in lowered and "transly-engine" not in lowered:
            report.fail(f"system Python is in the engine process group: {member}")
    report.note(f"engine process group {pid}: {len(members)} process(es)")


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
        no_python_in_group(probe.process.pid, report)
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
        probe.shutdown()
        code = probe.wait(5)
        report.require(code == 0, f"engine.shutdown exited with {code}, expected 0")
        time.sleep(0.2)
        members = process_group_members(pid)
        if members:
            report.fail(f"engine left {len(members)} owned process(es): {members}")
        else:
            report.note("engine shutdown left no owned process")
    except AuditError as error:
        report.fail(f"shutdown verification failed: {error}")
    finally:
        probe.close()

    # EOF is the macOS parent-death path: no explicit shutdown frame.
    eof = EngineProcess(engine, engine.parent)
    eof_pid = eof.process.pid
    try:
        eof.hello()
        eof.process.stdin.close()
        code = eof.wait(8)
        report.require(code == 0, f"stdin EOF exited with {code}, expected 0")
        time.sleep(0.2)
        members = process_group_members(eof_pid)
        if members:
            report.fail(f"stdin EOF left {len(members)} owned process(es): {members}")
        else:
            report.note("stdin EOF exited within 8s with no owned process")
    except AuditError as error:
        report.fail(f"EOF exit verification failed: {error}")
    finally:
        eof.close()


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def parse_checks(value: str) -> list[str]:
    names = [item.strip() for item in value.split(",") if item.strip()]
    if not names:
        raise AuditError("--checks must name at least one of resources,handshake,exit")
    unknown = sorted(set(names) - set(CHECKS))
    if unknown:
        raise AuditError(f"unknown checks: {', '.join(unknown)}")
    return names


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", required=True, type=Path, help=".app bundle or staged resource dir")
    parser.add_argument("--checks", default="resources,handshake,exit")
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--json", action="store_true", help="emit the report as JSON")
    args = parser.parse_args(argv)
    report = Report()
    try:
        checks = parse_checks(args.checks)
        package = args.package
        if not package.exists():
            raise AuditError(f"package path does not exist: {package}")
        resources = resolve_resource_dir(package)
        if "resources" in checks:
            resources = check_resources(package, args.repo_root, report) or resources
        if "handshake" in checks:
            check_handshake(resources, report)
        if "exit" in checks:
            check_exit(resources, report)
    except AuditError as error:
        report.fail(str(error))
        checks = locals().get("checks", [])
    document = {
        "package": str(args.package),
        "checks": checks,
        "ok": not report.failures,
        "failures": report.failures,
        "notes": report.notes,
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
