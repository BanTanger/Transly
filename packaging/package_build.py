"""Build-manifest and onedir staging helpers for ``scripts/package-desktop.py``.

The manifest is derived from files in this checkout, never from a developer's
local environment: versions come from the workspace/engine manifests, the
protocol version from the Rust runtime, the data schema version from the frozen
contracts, and the minimum OS from the Mach-O headers actually staged.

The llama runtime is copied as a self-contained directory. A host Homebrew build
is accepted for ``--profile smoke`` only; it is recorded as such in the manifest
and never described as compatible with the macOS 13 floor when its Mach-O
minimum OS says otherwise.
"""

from __future__ import annotations

import json
import os
import platform
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

PRODUCT = "Transly"
PROTOCOL_MIN = 1
SCHEMA_VERSION_FALLBACK = 1
MINIMUM_OS_FLOOR = {"darwin": "13.0", "windows": "10.0.19045"}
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
HOST_TARGETS = {
    ("darwin", "arm64"): "aarch64-apple-darwin",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("windows", "amd64"): "x86_64-pc-windows-msvc",
    ("windows", "x86_64"): "x86_64-pc-windows-msvc",
}
TARGET_PLATFORM = {
    "aarch64-apple-darwin": ("darwin", "aarch64"),
    "x86_64-apple-darwin": ("darwin", "x86_64"),
    "x86_64-pc-windows-msvc": ("windows", "x86_64"),
}
MANIFEST_FIELDS = (
    "product",
    "version",
    "build_id",
    "platform",
    "arch",
    "minimum_os",
    "protocol_version",
    "data_schema_version",
    "readable_schema_min",
    "readable_schema_max",
    "engine_version",
    "llama_build",
    "backend_names",
)


class BuildError(RuntimeError):
    """A build prerequisite or layout contract is missing."""


class PrerequisiteError(BuildError):
    """A tool or runtime artifact is absent; report it instead of faking one."""


@dataclass(frozen=True)
class RuntimeInfo:
    backend_names: tuple[str, ...]
    llama_build: str
    source: str
    compatible_with_floor: bool
    minimum_os: str
    notices: tuple[str, ...]


def host_target() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()
    key = (system, machine)
    if key not in HOST_TARGETS:
        raise PrerequisiteError(
            f"unsupported host {machine!r} on {system!r}; T04 builds macOS arm64/x86_64 "
            "or Windows x86_64 only"
        )
    return HOST_TARGETS[key]


def resolve_target(value: str) -> tuple[str, str, str]:
    """Return (target triple, platform, arch) for the host, rejecting cross builds."""
    host = host_target()
    requested = value.strip()
    if requested in {"host", "host-target", "host_target"}:
        requested = host
    if requested != host:
        raise PrerequisiteError(
            f"cross-build target {requested!r} is rejected: T04 builds only the host "
            f"target {host!r} on this machine"
        )
    target_platform, arch = TARGET_PLATFORM[host]
    return host, target_platform, arch


def _read_text(path: Path) -> str:
    return path.read_text(encoding="utf-8-sig")


def workspace_version(root: Path) -> str:
    text = _read_text(root / "Cargo.toml")
    section = re.search(r"^\[workspace\.package\](.*?)(?=^\[|\Z)", text, re.M | re.S)
    if not section:
        raise BuildError("Cargo.toml has no [workspace.package] section")
    version = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
    if not version:
        raise BuildError("workspace package version is missing")
    return version.group(1)


def engine_version(root: Path) -> str:
    text = _read_text(root / "engine" / "pyproject.toml")
    section = re.search(r"^\[project\](.*?)(?=^\[|\Z)", text, re.M | re.S)
    if not section:
        raise BuildError("engine/pyproject.toml has no [project] section")
    version = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
    if not version:
        raise BuildError("engine project version is missing")
    return version.group(1)


def protocol_version(root: Path) -> int:
    text = _read_text(root / "crates" / "runtime" / "src" / "engine" / "mod.rs")
    match = re.search(r"PROTOCOL_VERSION:\s*u32\s*=\s*(\d+)", text)
    if not match:
        raise BuildError("PROTOCOL_VERSION is missing from the engine runtime")
    version = int(match.group(1))
    if version < PROTOCOL_MIN:
        raise BuildError(f"protocol version {version} is below the supported minimum")
    return version


def data_schema_version(root: Path) -> int:
    """The persistence schema this build reads and writes.

    T05 owns the SQLite migrations. Before they exist the only frozen schema is
    the contract schema in this checkout, which is version 1. When a store
    schema constant appears, prefer it so the manifest cannot drift.
    """
    store = root / "crates" / "store" / "src"
    for path in sorted(store.rglob("*.rs")) if store.is_dir() else []:
        match = re.search(
            r"(?:pub\s+)?const\s+(?:DATA_|CURRENT_)?SCHEMA_VERSION\s*:\s*u32\s*=\s*(\d+)",
            _read_text(path),
        )
        if match:
            return int(match.group(1))
    contract = root / "contracts" / "schema.json"
    if contract.is_file():
        identifier = json.loads(_read_text(contract)).get("$id", "")
        match = re.search(r"/v(\d+)$", identifier)
        if match:
            return int(match.group(1))
    return SCHEMA_VERSION_FALLBACK


def build_id(root: Path, profile: str) -> str:
    try:
        commit = subprocess.run(
            ["git", "rev-parse", "--short=12", "HEAD"],
            cwd=root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        dirty = subprocess.run(
            ["git", "status", "--porcelain", "--untracked-files=no"],
            cwd=root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError) as error:
        raise PrerequisiteError(f"git metadata is required for build_id: {error}") from error
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    suffix = "-dirty" if dirty else ""
    return f"{commit}{suffix}-{profile}-{stamp}"


def is_macho(path: Path) -> bool:
    try:
        magic = path.open("rb").read(4)
    except OSError:
        return False
    return magic in {
        b"\xcf\xfa\xed\xfe",  # 64-bit little endian
        b"\xfe\xed\xfa\xcf",  # 64-bit big endian
        b"\xca\xfe\xba\xbe",  # universal, 32-bit fat headers
        b"\xca\xfe\xba\xbf",  # universal, 64-bit fat headers
    }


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
        if cmd == 0x32 and len(data) >= cursor + 16:  # LC_BUILD_VERSION
            version = int.from_bytes(data[cursor + 12 : cursor + 16], "little" if endian == "<" else "big")
            minimum = _packed_version(version)
        elif cmd == 0x24 and len(data) >= cursor + 12:  # LC_VERSION_MIN_MACOSX
            version = int.from_bytes(data[cursor + 8 : cursor + 12], "little" if endian == "<" else "big")
            minimum = _packed_version(version)
        cursor += cmdsize
    return minimum


def mach_o_minimum_os(path: Path) -> str | None:
    """Read the highest minimum macOS version from a thin or universal Mach-O."""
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
            if wide:
                offset = int.from_bytes(data[cursor + 8 : cursor + 16], "big")
            else:
                offset = int.from_bytes(data[cursor + 8 : cursor + 12], "big")
            value = _thin_macho_minimum_os(data, offset)
            if value:
                minimums.append(value)
            cursor += entry_size
    else:
        value = _thin_macho_minimum_os(data, 0)
        if value:
            minimums.append(value)
    return max(minimums, key=_version_tuple) if minimums else None


def _version_tuple(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


def maximum_macho_minimum_os(root: Path) -> str | None:
    if sys.platform != "darwin" or not root.exists():
        return None
    found: list[str] = []
    for path in root.rglob("*"):
        if not path.is_file() or path.is_symlink():
            continue
        minimum = mach_o_minimum_os(path)
        if minimum:
            found.append(minimum)
    return max(found, key=_version_tuple) if found else None


def _native_architectures(path: Path) -> set[str]:
    """Architectures in a Mach-O or PE file, using only host tools/headers."""
    if sys.platform == "darwin":
        result = subprocess.run(["lipo", "-archs", str(path)], capture_output=True, text=True)
        if result.returncode != 0:
            return set()
        names = {"arm64": "arm64", "arm64e": "arm64", "x86_64": "x86_64"}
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
    name = {0x8664: "x86_64", 0xAA64: "arm64"}.get(machine)
    return {name} if name else set()


def assert_native_arch(path: Path) -> None:
    host = "arm64" if platform.machine().lower() in {"arm64", "aarch64"} else "x86_64"
    architectures = _native_architectures(path)
    if host not in architectures:
        raise PrerequisiteError(
            f"{path} has architecture(s) {sorted(architectures) or 'unknown'}, "
            f"not the host architecture {host}"
        )


def _run(command: list[str], *, cwd: Path | None = None) -> str:
    try:
        result = subprocess.run(command, cwd=cwd, capture_output=True, text=True)
    except OSError as error:
        raise PrerequisiteError(f"{command[0]} is unavailable: {error}") from error
    if result.returncode != 0:
        raise BuildError(f"{' '.join(command)} failed: {result.stderr.strip() or result.stdout.strip()}")
    return result.stdout


def llama_build(executable: Path) -> str:
    result = subprocess.run([str(executable), "--version"], capture_output=True, text=True, timeout=15)
    if result.returncode:
        raise BuildError("staged llama-server version probe failed")
    output = result.stdout + "\n" + result.stderr
    match = re.search(r"^version:\s*(\S+)(?:\s*\((.*)\))?", output, re.M)
    if not match:
        raise BuildError(f"cannot read llama.cpp build version from {executable}")
    build = match.group(1)
    revision = match.group(2)
    return f"{build} ({revision})" if revision else build


def _macho_dependencies(path: Path) -> list[str]:
    output = _run(["otool", "-L", str(path)])
    return [line.strip().split(" (", 1)[0] for line in output.splitlines()[1:] if line.strip()]


def _macho_rpaths(path: Path) -> list[str]:
    output = _run(["otool", "-l", str(path)])
    return re.findall(r"^\s*path\s+(.+?)\s+\(offset", output, re.M)


def _copy_runtime_dylib(source: Path, destination: Path) -> None:
    shutil.copy2(source, destination)
    os.chmod(destination, 0o755)


def _stage_macos_runtime(binary: Path, lib_dir: Path, destination: Path, prefixes: list[Path]) -> tuple[str, ...]:
    """Copy a llama-server plus its full dylib closure and rewrite to @loader_path."""
    if not binary.is_file():
        raise PrerequisiteError(f"llama-server is missing at {binary}")
    shutil.copy2(binary, destination / binary.name)
    os.chmod(destination / binary.name, 0o755)

    available: dict[str, Path] = {}
    for directory in [lib_dir, *prefixes]:
        if directory.is_dir():
            for lib in sorted(directory.glob("*.dylib")):
                available.setdefault(lib.name, lib)
    pending: list[Path] = [binary]

    while pending:
        source = pending.pop()
        for dependency in _macho_dependencies(source):
            if dependency.startswith("/usr/lib/") or dependency.startswith("/System/"):
                continue
            name = Path(dependency).name
            if name == source.name:
                continue
            target = destination / name
            candidate: Path | None
            if dependency.startswith("@loader_path/"):
                candidate = (source.parent / dependency.removeprefix("@loader_path/")).resolve()
            elif dependency.startswith("@rpath/"):
                candidate = available.get(name)
            else:
                path = Path(dependency)
                candidate = path if path.is_file() else available.get(name)
            if candidate is None or not candidate.is_file():
                raise BuildError(f"{source.name} depends on {dependency} which was not found")
            if target.exists():
                continue
            _copy_runtime_dylib(candidate, target)
            available.setdefault(name, candidate)
            pending.append(candidate)

    # Rewrite every Mach-O in the destination to resolve only beside itself.
    for staged in sorted(destination.iterdir()):
        if not staged.is_file():
            continue
        if not is_macho(staged):
            continue
        rpaths = _macho_rpaths(staged)
        if "@loader_path" not in rpaths:
            _run(["install_name_tool", "-add_rpath", "@loader_path", str(staged)])
        for dependency in _macho_dependencies(staged):
            if dependency.startswith("/usr/lib/") or dependency.startswith("/System/"):
                continue
            name = Path(dependency).name
            if name == staged.name:
                continue
            replacement = f"@loader_path/{name}"
            if dependency == replacement:
                continue
            if not (destination / name).is_file():
                raise BuildError(f"{staged.name} depends on {dependency} which was not staged")
            _run(["install_name_tool", "-change", dependency, replacement, str(staged)])
        if staged.suffix == ".dylib":
            _run(["install_name_tool", "-id", f"@loader_path/{staged.name}", str(staged)])
        # Always refresh the signature; ad-hoc signing of the app happens later.
        _run(["codesign", "--force", "--sign", "-", str(staged)])
    return tuple(sorted(path.name for path in destination.glob("*.dylib")))


def _verify_macos_runtime(destination: Path) -> None:
    for staged in sorted(destination.iterdir()):
        if not staged.is_file() or not is_macho(staged):
            continue
        rpaths = _macho_rpaths(staged)
        for dependency in _macho_dependencies(staged):
            if dependency.startswith("/usr/lib/") or dependency.startswith("/System/"):
                continue
            if Path(dependency).name == staged.name:
                continue
            if dependency.startswith("@loader_path/"):
                resolved = destination / dependency.removeprefix("@loader_path/")
            elif dependency.startswith("@rpath/"):
                name = Path(dependency).name
                if "@loader_path" not in rpaths:
                    raise BuildError(f"{staged.name} uses @rpath without @loader_path")
                resolved = destination / name
            else:
                raise BuildError(
                    f"{staged.name} keeps an absolute dependency {dependency}; "
                    "the runtime is not self-contained"
                )
            if not resolved.is_file():
                raise BuildError(f"{staged.name} dependency {dependency} does not resolve")


def stage_runtime(
    root: Path,
    destination_root: Path,
    *,
    backend: str,
    llama_source: Path | None,
) -> RuntimeInfo:
    """Stage runtime/llama/<backend> and return its provenance."""
    if llama_source is not None and not llama_source.is_dir():
        raise PrerequisiteError(f"--llama-source {llama_source} is not a directory")
    staging = llama_source or (root / "staging" / "llama")
    if staging.exists():
        for backend_dir in sorted(path for path in staging.iterdir() if path.is_dir()):
            target = destination_root / backend_dir.name
            if target.exists():
                shutil.rmtree(target)
            shutil.copytree(backend_dir, target)
            _verify_runtime_dir(target, backend_dir.name)
            _assert_no_weights(target)
        return _runtime_info(root, destination_root, "staging/llama" if not llama_source else "explicit-llama-source")

    if sys.platform != "darwin":
        raise PrerequisiteError(
            "no staging/llama runtime is present; T04 does not invent a Windows llama build"
        )
    executable = shutil.which("llama-server")
    if not executable:
        raise PrerequisiteError(
            "no staging/llama runtime and no llama-server on PATH; provide a verified "
            "runtime directory with --llama-source or install staging/llama"
        )
    resolved = Path(executable).resolve()
    lib_dir = resolved.parent.parent / "lib"
    if not lib_dir.is_dir():
        lib_dir = Path("/opt/homebrew/opt/llama.cpp/lib")
    target = destination_root / backend
    target.mkdir(parents=True, exist_ok=True)
    prefixes = [Path("/opt/homebrew/opt/llama.cpp"), Path("/opt/homebrew")]
    staged_libs = _stage_macos_runtime(resolved, lib_dir, target, prefixes)
    assert_native_arch(target / "llama-server")
    if not staged_libs:
        raise BuildError("llama runtime staging produced no dylibs")
    _verify_macos_runtime(target)
    _assert_no_weights(target)
    keg = resolved.parent.parent
    notices = []
    for name in ("LICENSE", "AUTHORS", "README.md", "sbom.spdx.json"):
        candidate = keg / name
        if candidate.is_file():
            shutil.copy2(candidate, target / name)
            notices.append(name)
    if "LICENSE" not in notices:
        raise BuildError("llama runtime has no LICENSE to ship as a notice")
    if any(target.glob("libssl*")) or any(target.glob("libcrypto*")):
        openssl_license = Path("/opt/homebrew/opt/openssl@3/LICENSE.txt")
        if openssl_license.is_file():
            shutil.copy2(openssl_license, target / "LICENSE-openssl.txt")
            notices.append("LICENSE-openssl.txt")
        else:
            raise BuildError("OpenSSL libraries are staged without their license notice")
    version = llama_build(target / "llama-server")
    provenance = (
        f"Host Homebrew llama.cpp {version}. Copied from the local Homebrew installation "
        "for a smoke package only. Its Mach-O minimum OS is read from the binaries; this "
        "package is not claimed to run on macOS 13.\n"
    )
    (target / "NOTICES.txt").write_text(provenance, encoding="utf-8")
    notices.append("NOTICES.txt")
    return _runtime_info(root, destination_root, "host-homebrew")


def _assert_no_weights(directory: Path) -> None:
    for path in directory.rglob("*"):
        if not path.is_file():
            continue
        if path.suffix.lower() in WEIGHT_SUFFIXES or (
            path.suffix.lower() == ".bin" and path.stat().st_size > 4 * 1024 * 1024
        ):
            raise BuildError(f"model weights must not be bundled: {path}")


def _verify_runtime_dir(directory: Path, backend: str) -> None:
    binary = directory / ("llama-server.exe" if sys.platform == "win32" else "llama-server")
    if not binary.is_file():
        raise BuildError(f"runtime/llama/{backend} has no llama-server")
    assert_native_arch(binary)
    if sys.platform == "darwin":
        _verify_macos_runtime(directory)
    notices = [path for path in directory.iterdir() if path.name.startswith(("LICENSE", "NOTICE", "AUTHORS"))]
    if not notices:
        raise BuildError(f"runtime/llama/{backend} has no license notice")


def _runtime_info(root: Path, destination_root: Path, source: str) -> RuntimeInfo:
    backends = tuple(sorted(path.name for path in destination_root.iterdir() if path.is_dir()))
    if not backends:
        raise BuildError("no llama runtime backend was staged")
    primary = destination_root / backends[0]
    binary = primary / ("llama-server.exe" if sys.platform == "win32" else "llama-server")
    build = llama_build(binary)
    minimum = maximum_macho_minimum_os(destination_root) or MINIMUM_OS_FLOOR.get(platform.system().lower(), "0")
    floor = MINIMUM_OS_FLOOR.get(platform.system().lower(), "0")
    notices = tuple(
        sorted(
            path.name
            for path in primary.iterdir()
            if path.name.startswith(("LICENSE", "NOTICE", "AUTHORS")) or path.name == "NOTICES.txt"
        )
    )
    return RuntimeInfo(
        backend_names=backends,
        llama_build=build,
        source=source,
        compatible_with_floor=_version_tuple(minimum) <= _version_tuple(floor),
        minimum_os=minimum,
        notices=notices,
    )


def manifest(
    root: Path,
    *,
    profile: str,
    target_platform: str,
    arch: str,
    runtime: RuntimeInfo,
    resources: Path,
) -> dict:
    schema = data_schema_version(root)
    product_version = workspace_version(root)
    tauri = json.loads((root / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8-sig"))
    if tauri.get("version") != product_version or tauri.get("productName") != PRODUCT:
        raise BuildError(
            "src-tauri/tauri.conf.json version/productName does not match the workspace"
        )
    engine = engine_version(root)
    protocol = protocol_version(root)
    floor = MINIMUM_OS_FLOOR[target_platform]
    binary_floor = maximum_macho_minimum_os(resources)
    candidates = [floor, runtime.minimum_os]
    if binary_floor:
        candidates.append(binary_floor)
    if profile == "release" and not runtime.compatible_with_floor:
        raise BuildError(
            f"release packaging requires a runtime whose minimum OS is {floor}; "
            f"the staged runtime needs {runtime.minimum_os}"
        )
    minimum = max(candidates, key=_version_tuple)
    return {
        "product": PRODUCT,
        "version": product_version,
        "build_id": build_id(root, profile),
        "profile": profile,
        "platform": target_platform,
        "arch": arch,
        "minimum_os": minimum,
        "minimum_os_target": floor,
        "protocol_version": protocol,
        "data_schema_version": schema,
        "readable_schema_min": schema,
        "readable_schema_max": schema,
        "engine_version": engine,
        "llama_build": runtime.llama_build,
        "backend_names": list(runtime.backend_names),
        "runtime_provenance": {
            "source": runtime.source,
            "compatible_with_target_floor": runtime.compatible_with_floor,
            "notices": list(runtime.notices),
        },
    }


def write_manifests(root: Path, document: dict) -> tuple[Path, Path]:
    committed = root / "packaging" / "build-manifest.json"
    staged = root / "build" / "desktop-resources" / "build-manifest.json"
    text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    committed.write_text(text, encoding="utf-8")
    staged.parent.mkdir(parents=True, exist_ok=True)
    staged.write_text(text, encoding="utf-8")
    return committed, staged


def validate_manifest(document: dict, *, platform_name: str, arch_name: str) -> list[str]:
    problems: list[str] = []
    for field in MANIFEST_FIELDS:
        if field not in document:
            problems.append(f"build-manifest is missing {field}")
    if document.get("product") != PRODUCT:
        problems.append("build-manifest product is not Transly")
    version = document.get("version")
    if not isinstance(version, str) or not re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?", version):
        problems.append("build-manifest version is not SemVer")
    if not isinstance(document.get("build_id"), str) or not document["build_id"]:
        problems.append("build-manifest build_id is empty")
    if document.get("platform") != platform_name:
        problems.append(f"build-manifest platform {document.get('platform')!r} != {platform_name!r}")
    if document.get("arch") != arch_name:
        problems.append(f"build-manifest arch {document.get('arch')!r} != {arch_name!r}")
    if document.get("protocol_version") != protocol_version(Path(__file__).resolve().parent.parent):
        problems.append("build-manifest protocol_version does not match the runtime")
    schema = document.get("data_schema_version")
    low = document.get("readable_schema_min")
    high = document.get("readable_schema_max")
    if not all(isinstance(value, int) and value >= 1 for value in (schema, low, high)):
        problems.append("build-manifest schema versions must be positive integers")
    elif not (low <= schema <= high):
        problems.append("build-manifest data_schema_version is outside the readable range")
    if not isinstance(document.get("backend_names"), list) or not document["backend_names"]:
        problems.append("build-manifest backend_names is empty")
    if not isinstance(document.get("minimum_os"), str):
        problems.append("build-manifest minimum_os is missing")
    text = json.dumps(document, ensure_ascii=False)
    if re.search(r'"(?:/[A-Za-z]|[A-Za-z]:\\\\)', text):
        problems.append("build-manifest contains a local absolute path")
    return problems
