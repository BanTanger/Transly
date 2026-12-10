"""Build-manifest and onedir staging helpers for ``scripts/package-desktop.py``.

Product versions are read from this checkout. A smoke build may stage the host
runtime; its measured build identity and minimum OS remain explicit. The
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

import transly_macho as macho

PRODUCT = "Transly"
PROTOCOL_MIN = 1
SCHEMA_VERSION_FALLBACK = 1
# T04 ships the onedir smoke build; T29 extends the same packager with a
# ``release`` profile that adds nested signing, the zip round-trip, the artifact
# manifest and the freeze step. No other profile is accepted.
BUILD_PROFILES = ("smoke", "release")
# The manifest schema declares exactly one minimum OS per platform. The measured
# value of a host smoke runtime is disclosed separately as ``minimum_os_measured``.
MINIMUM_OS_SCHEMA = {"darwin": "13.0", "windows": "10.0.19045"}
# ``docs/design/20-desktop-integration.md`` §5: the fixed install path a manual
# replacement targets, and §6: the single data root (``appLocalDataDir``). A
# manual overwrite replaces only the install path, so the two roots must never
# resolve to the same directory; the build and the audit both refuse that layout.
INSTALL_PATHS = {
    "darwin": "/Applications/Transly.app",
    "windows": "%LOCALAPPDATA%\\Programs\\com.transly.app",
}
DATA_ROOTS = {
    "darwin": "~/Library/Application Support/com.transly.app",
    "windows": "%LOCALAPPDATA%\\com.transly.app",
}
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


def _normalize_root(path: str) -> str:
    """A path comparison key that ignores separator style and a trailing slash."""
    return path.replace("\\", "/").lower().rstrip("/")


def install_data_separated(install: str, data: str) -> bool:
    """True when the install path and the data root are distinct directories.

    Neither may contain the other: a manual replacement overwrites the install
    path and must never reach a directory that holds user data.
    """
    install = _normalize_root(install)
    data = _normalize_root(data)
    if not install or not data:
        return False
    return install != data and not install.startswith(data + "/") and not data.startswith(install + "/")


def assert_install_data_separation(platform: str) -> None:
    """Design §6: the fixed install path and the data root must be separate.

    Raising here makes a mistaken layout fail the build, not just the audit.
    """
    install = INSTALL_PATHS.get(platform)
    data = DATA_ROOTS.get(platform)
    if install is None or data is None or not install_data_separated(install, data):
        raise BuildError(
            f"install path {install!r} and data root {data!r} for {platform!r} "
            "are not separate; a manual replacement would wipe user data"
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


def sha256_file(path: Path) -> str:
    """Lowercase SHA-256 hex of a file, shared by the packager and the freeze step."""
    import hashlib

    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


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

    Once ``crates/store/src`` exists its schema constant is the only source of
    truth: every published manifest must name the version the store migrations
    write into ``PRAGMA user_version``, not the contract schema identity. A
    store that declares no such constant is a build error rather than a silent
    fallback to version 1, which the updater would reject as too old. Only a
    checkout without the store crate falls back to ``contracts/schema.json``.
    """
    store = root / "crates" / "store" / "src"
    if store.is_dir():
        for path in sorted(store.rglob("*.rs")):
            match = re.search(
                r"const\s+(?:DATA_|CURRENT_)?SCHEMA_VERSION\s*:\s*\w+\s*=\s*(\d+)",
                _read_text(path),
            )
            if match:
                return int(match.group(1))
        raise BuildError(
            "crates/store/src declares no CURRENT_SCHEMA_VERSION; the manifest "
            "schema cannot be derived from the store migrations"
        )
    contract = root / "contracts" / "schema.json"
    if contract.is_file():
        identifier = json.loads(_read_text(contract)).get("$id", "")
        match = re.search(r"/v(\d+)$", identifier)
        if match:
            return int(match.group(1))
    return SCHEMA_VERSION_FALLBACK


def source_state(root: Path) -> tuple[str, bool]:
    """The reviewed commit this build starts from, and whether it is patched."""
    try:
        commit = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        dirty = bool(
            subprocess.run(
                ["git", "status", "--porcelain", "--untracked-files=no"],
                cwd=root,
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
        )
    except (OSError, subprocess.CalledProcessError) as error:
        raise PrerequisiteError(f"git metadata is required for build_id: {error}") from error
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise PrerequisiteError(f"git rev-parse HEAD returned an unusable commit {commit!r}")
    return commit, dirty


def build_id(root: Path, profile: str, source: tuple[str, bool] | None = None) -> str:
    """``<commit>-<profile>-<UTC stamp>``; the manifest also carries the full commit."""
    commit, dirty = source or source_state(root)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    suffix = "-dirty" if dirty else ""
    return f"{commit[:12]}{suffix}-{profile}-{stamp}"


# Arch and minimum-OS reading live in ``transly_macho`` so the builder and the
# auditor cannot drift apart.
is_macho = macho.is_macho
mach_o_minimum_os = macho.minimum_os


def maximum_macho_minimum_os(root: Path) -> str | None:
    if sys.platform != "darwin" or not root.exists():
        return None
    found: list[str] = []
    for path in root.rglob("*"):
        if not path.is_file() or path.is_symlink():
            continue
        minimum = macho.minimum_os(path)
        if minimum:
            found.append(minimum)
    return max(found, key=macho.version_tuple) if found else None


def assert_native_arch(path: Path) -> None:
    host = macho.host_arch()
    architectures = macho.native_architectures(path)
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


LLAMA_PROBE_TIMEOUT = 60.0
# A first Metal build compiles the pipeline library on the cold cache, which can
# exceed the steady-state ``--version`` latency by an order of magnitude. The
# probe retries once before it declares the runtime unidentifiable, so a warm-up
# compile is not mistaken for a hung binary.
LLAMA_PROBE_ATTEMPTS = 2


def llama_build(executable: Path) -> str:
    last_timeout: subprocess.TimeoutExpired | None = None
    for attempt in range(1, LLAMA_PROBE_ATTEMPTS + 1):
        try:
            result = subprocess.run(
                [str(executable), "--version"],
                capture_output=True,
                text=True,
                timeout=LLAMA_PROBE_TIMEOUT,
            )
        except subprocess.TimeoutExpired as error:
            last_timeout = error
            continue
        except OSError as error:
            raise PrerequisiteError(f"cannot run {executable}: {error}") from error
        if result.returncode:
            raise BuildError("staged llama-server version probe failed")
        output = result.stdout + "\n" + result.stderr
        match = re.search(r"^version:\s*(\S+)(?:\s*\((.*)\))?", output, re.M)
        if not match:
            raise BuildError(f"cannot read llama.cpp build version from {executable}")
        build = match.group(1)
        revision = match.group(2)
        return f"{build} ({revision})" if revision else build
    assert last_timeout is not None
    raise BuildError(
        f"{executable.name} --version did not answer within {LLAMA_PROBE_TIMEOUT:.0f}s "
        f"across {LLAMA_PROBE_ATTEMPTS} attempts; the runtime cannot be identified"
    )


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


def arch_homebrew_prefix(machine: str | None = None) -> Path:
    """The prefix Homebrew itself uses on this CPU architecture.

    Apple Silicon installs under ``/opt/homebrew`` and Intel under
    ``/usr/local``. Reading the architecture keeps an x86_64 host off the ARM
    prefix instead of failing later at a license or dylib lookup.
    """
    machine = (machine or platform.machine()).lower()
    if machine in {"arm64", "aarch64"}:
        return Path("/opt/homebrew")
    if machine in {"x86_64", "amd64"}:
        return Path("/usr/local")
    raise PrerequisiteError(f"no Homebrew prefix is defined for the host architecture {machine!r}")


def homebrew_prefix() -> Path:
    """Resolve the host Homebrew prefix, or refuse instead of guessing one."""
    explicit = os.environ.get("HOMEBREW_PREFIX")
    if explicit:
        candidate = Path(explicit)
        if (candidate / "bin" / "brew").is_file():
            return candidate
        raise PrerequisiteError(f"HOMEBREW_PREFIX {explicit} has no bin/brew")
    brew = shutil.which("brew")
    if brew:
        result = subprocess.run([brew, "--prefix"], capture_output=True, text=True)
        if result.returncode == 0 and result.stdout.strip():
            return Path(result.stdout.strip())
        raise PrerequisiteError(
            f"{brew} --prefix failed: {result.stderr.strip() or 'no output'}"
        )
    candidate = arch_homebrew_prefix()
    if (candidate / "bin" / "brew").is_file() or (candidate / "opt").is_dir():
        return candidate
    raise PrerequisiteError(
        f"no Homebrew installation found at {candidate} and no brew on PATH; "
        "pass --llama-source with a validated runtime instead of relying on a guessed prefix"
    )


def homebrew_keg(name: str, prefix: Path) -> Path:
    """A keg path resolved by Homebrew itself, then by the architecture prefix."""
    if shutil.which("brew"):
        result = subprocess.run(["brew", "--prefix", name], capture_output=True, text=True)
        if result.returncode == 0 and result.stdout.strip():
            return Path(result.stdout.strip())
    return prefix / "opt" / name


def stage_runtime(
    root: Path,
    destination_root: Path,
    *,
    backend: str,
    llama_source: Path | None,
    bundle_runtime: bool = True,
) -> RuntimeInfo | None:
    """Stage runtime/llama/<backend> and return its provenance.

    A release package no longer bundles `llama-server`: the app shows a download
    link instead (issue #121), so `bundle_runtime=False` returns `None` and the
    installer stays small. The smoke profile keeps a local runtime for testing.
    """
    if not bundle_runtime:
        return None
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
    prefix = homebrew_prefix()
    keg = homebrew_keg("llama.cpp", prefix)
    lib_dir = resolved.parent.parent / "lib"
    if not lib_dir.is_dir():
        lib_dir = keg / "lib"
    if not lib_dir.is_dir():
        raise PrerequisiteError(f"cannot find the llama.cpp lib directory under {keg}")
    target = destination_root / backend
    target.mkdir(parents=True, exist_ok=True)
    prefixes = [keg, prefix]
    staged_libs = _stage_macos_runtime(resolved, lib_dir, target, prefixes)
    assert_native_arch(target / "llama-server")
    if not staged_libs:
        raise BuildError("llama runtime staging produced no dylibs")
    _verify_macos_runtime(target)
    _assert_no_weights(target)
    notices = []
    for name in ("LICENSE", "AUTHORS", "README.md", "sbom.spdx.json"):
        candidate = keg / name
        if candidate.is_file():
            shutil.copy2(candidate, target / name)
            notices.append(name)
    if "LICENSE" not in notices:
        raise BuildError("llama runtime has no LICENSE to ship as a notice")
    if any(target.glob("libssl*")) or any(target.glob("libcrypto*")):
        openssl_license = homebrew_keg("openssl@3", prefix) / "LICENSE.txt"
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
    # The llama.cpp MIT license is the one notice a backend must carry; a
    # provenance note or an AUTHORS list is not a substitute for it.
    if not (directory / "LICENSE").is_file():
        raise BuildError(f"runtime/llama/{backend} has no LICENSE notice")


def _runtime_info(root: Path, destination_root: Path, source: str) -> RuntimeInfo:
    backends = tuple(sorted(path.name for path in destination_root.iterdir() if path.is_dir()))
    if not backends:
        raise BuildError("no llama runtime backend was staged")
    primary = destination_root / backends[0]
    binary = primary / ("llama-server.exe" if sys.platform == "win32" else "llama-server")
    build = llama_build(binary)
    host_platform = platform.system().lower()
    floor = MINIMUM_OS_SCHEMA.get(host_platform, "0")
    minimum = maximum_macho_minimum_os(destination_root) or floor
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
        compatible_with_floor=macho.version_tuple(minimum) <= macho.version_tuple(floor),
        minimum_os=minimum,
        notices=notices,
    )


def manifest(
    root: Path,
    *,
    profile: str,
    target_platform: str,
    arch: str,
    runtime: RuntimeInfo | None,
    resources: Path,
) -> dict:
    schema = data_schema_version(root)
    product_version = workspace_version(root)
    tauri = json.loads((root / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8-sig"))
    if tauri.get("version") != product_version or tauri.get("productName") != PRODUCT:
        raise BuildError(
            "src-tauri/tauri.conf.json version/productName does not match the workspace"
        )
    if profile not in BUILD_PROFILES:
        raise BuildError(
            f"unknown profile {profile!r}; expected one of {list(BUILD_PROFILES)}"
        )
    if target_platform not in MINIMUM_OS_SCHEMA:
        raise BuildError(
            f"platform {target_platform!r} has no minimum-OS schema entry; "
            f"expected one of {sorted(MINIMUM_OS_SCHEMA)}"
        )
    assert_install_data_separation(target_platform)
    engine = engine_version(root)
    protocol = protocol_version(root)
    schema_floor = MINIMUM_OS_SCHEMA[target_platform]
    binary_floor = maximum_macho_minimum_os(resources)
    measured = runtime.minimum_os if runtime is not None else schema_floor
    if binary_floor and macho.version_tuple(binary_floor) > macho.version_tuple(measured):
        measured = binary_floor
    if macho.version_tuple(measured) < macho.version_tuple(schema_floor):
        measured = schema_floor
    source = source_state(root)
    return {
        "product": PRODUCT,
        "version": product_version,
        "build_id": build_id(root, profile, source),
        "profile": profile,
        "platform": target_platform,
        "arch": arch,
        "source_commit": source[0],
        "source_dirty": source[1],
        "minimum_os": schema_floor,
        "minimum_os_measured": measured,
        "protocol_version": protocol,
        "data_schema_version": schema,
        "readable_schema_min": schema,
        "readable_schema_max": schema,
        "engine_version": engine,
        # A release package ships no llama.cpp runtime (issue #121); the app
        # links to the pinned release instead, so these three fields are null
        # for that profile.
        "llama_build": runtime.llama_build if runtime is not None else None,
        "backend_names": list(runtime.backend_names) if runtime is not None else [],
        "runtime_provenance": (
            {
                "source": runtime.source,
                "compatible_with_target_floor": runtime.compatible_with_floor,
                "notices": list(runtime.notices),
            }
            if runtime is not None
            else None
        ),
    }


def write_manifests(root: Path, document: dict) -> tuple[Path, Path]:
    committed = root / "packaging" / "build-manifest.json"
    staged = root / "build" / "desktop-resources" / "build-manifest.json"
    text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    committed.write_text(text, encoding="utf-8")
    staged.parent.mkdir(parents=True, exist_ok=True)
    staged.write_text(text, encoding="utf-8")
    return committed, staged
