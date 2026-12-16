#!/usr/bin/env python3
"""Build the real PyInstaller onedir sidecar and the minimal Tauri package.

Usage:
    python scripts/package-desktop.py --target aarch64-apple-darwin --profile smoke
    python scripts/package-desktop.py --target aarch64-apple-darwin --profile release

Only the host target is built. Cross-architecture staging and fake runtimes are
rejected instead of being simulated. T04 produces the smoke onedir; T29 extends
the same packager with ``release``, which adds the signed-zip round-trip and the
artifact manifest that ``audit-package.py --checks all`` freezes.

The output layout is the one in docs/design/20-desktop-integration.md §5:
``build/desktop-resources/{sidecar,runtime,build-manifest.json}`` is staged first
and is kept separate from ``frontend/dist``. The Tauri build then copies it into
the app resources. A smoke package may use a host Homebrew llama runtime; the
manifest records the runtime's actual minimum OS instead of claiming the macOS 13
floor.
"""

from __future__ import annotations

import argparse
import json
import os
import plistlib
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "packaging"))

import package_build as build  # noqa: E402



class CommandError(RuntimeError):
    pass


def run(command: list[str], *, cwd: Path = ROOT, env: dict[str, str] | None = None) -> str:
    try:
        result = subprocess.run(
            command,
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
        )
    except OSError as error:
        raise build.PrerequisiteError(f"{command[0]} is unavailable: {error}") from error
    if result.returncode != 0:
        raise CommandError(
            f"{' '.join(command)} failed with {result.returncode}:\n"
            f"{result.stdout.strip()}\n{result.stderr.strip()}"
        )
    return result.stdout


def python_312(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit).expanduser())
    else:
        found = shutil.which("python3.12")
        if found:
            candidates.append(Path(found))
        uv = shutil.which("uv")
        if uv:
            try:
                discovered = run([uv, "python", "find", "3.12"]).strip()
                if discovered:
                    candidates.append(Path(discovered))
            except (CommandError, build.PrerequisiteError):
                pass
    for candidate in candidates:
        if not candidate.is_file():
            continue
        version = run(
            [str(candidate), "-c", "import sys; print('%d.%d' % sys.version_info[:2])"]
        ).strip()
        if version == "3.12":
            return candidate.resolve()
    raise build.PrerequisiteError(
        "CPython 3.12 is required for PyInstaller; install python3.12 or pass --python"
    )


def ensure_build_venv(root: Path, interpreter: Path) -> Path:
    venv_dir = root / ".venv-build"
    python = venv_dir / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")
    if not python.is_file():
        run([str(interpreter), "-m", "venv", str(venv_dir)])
    version = run([str(python), "-c", "import sys; print('%d.%d' % sys.version_info[:2])"]).strip()
    if version != "3.12":
        raise build.PrerequisiteError(
            f"{venv_dir} was created with Python {version}; remove it and rerun with 3.12"
        )
    return python


def install_build_lock(root: Path, python: Path) -> None:
    lock = root / "engine" / "requirements-build.lock"
    if not lock.is_file():
        raise build.PrerequisiteError(f"{lock} is missing")
    run(
        [
            str(python),
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--no-deps",
            "--require-hashes",
            "-r",
            str(lock),
        ]
    )
    sync_build_venv(lock, python)


def locked_names(lock: Path) -> set[str]:
    """Every distribution the lock pins, normalized the way pip reports it."""

    names: set[str] = set()
    for line in lock.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or stripped.startswith("--"):
            continue
        if "==" in stripped:
            names.add(_distribution_key(stripped.split("==", 1)[0]))
    return names


def _distribution_key(name: str) -> str:
    return name.strip().lower().replace("_", "-").replace(".", "-")


# pip's own tooling is not in the lock and uninstalling it would break the next
# install. Everything else in `.venv-build` must come from the lock.
BUILD_VENV_KEEP = frozenset({"pip", "setuptools", "wheel"})


def stale_distributions(installed: list[str], locked: set[str]) -> list[str]:
    """Installed distributions the lock no longer pins, normalized and sorted."""

    return sorted(
        {_distribution_key(name) for name in installed} - locked - BUILD_VENV_KEEP
    )


def sync_build_venv(lock: Path, python: Path) -> list[str]:
    """Remove distributions the lock no longer pins.

    `.venv-build` outlives the lock. After the Playwright dependency left the
    lock, the installed copy stayed in the venv and PyInstaller collected it
    again: a 154 MB browser driver came back into the sidecar that the lock no
    longer declares. Converging the venv to the lock keeps a removed dependency
    removed.
    """

    listing = json.loads(
        run([str(python), "-m", "pip", "list", "--disable-pip-version-check", "--format", "json"])
    )
    installed = [entry["name"] for entry in listing if isinstance(entry, dict) and "name" in entry]
    stale = stale_distributions(installed, locked_names(lock))
    if stale:
        run([str(python), "-m", "pip", "uninstall", "--disable-pip-version-check", "-y", *stale])
    return stale


def engine_hidden_imports(root: Path) -> list[str]:
    """Every `transly_engine` module as a `--hidden-import`, sorted and stable."""
    package = root / "engine" / "transly_engine"
    modules: list[str] = []
    for path in sorted(package.rglob("*.py")):
        if "__pycache__" in path.parts:
            continue
        relative = path.relative_to(root / "engine").with_suffix("")
        parts = list(relative.parts)
        if parts[-1] == "__init__":
            parts.pop()
        modules.append(".".join(parts))
    names: list[str] = []
    for module in modules:
        names.extend(["--hidden-import", module])
    return names


def build_sidecar(root: Path, python: Path) -> Path:
    resources = root / "build" / "desktop-resources"
    if resources.exists():
        shutil.rmtree(resources)
    distpath = resources / "sidecar"
    distpath.mkdir(parents=True)
    env = os.environ.copy()
    for key in ("PYTHONPATH", "PYTHONHOME", "PYTHONSTARTUP"):
        env.pop(key, None)
    run(
        [
            str(python),
            "-m",
            "PyInstaller",
            "--onedir",
            "--console",
            "--clean",
            "--noconfirm",
            "--name",
            "transly-engine",
            "--contents-directory",
            "_internal",
            "--distpath",
            str(distpath),
            "--paths",
            str(root / "engine"),
            # The protocol server imports the pipeline dispatch and its
            # registrations lazily, so static analysis alone misses them and
            # the packaged engine would answer every run with
            # ENGINE_NOT_READY. Name every engine module explicitly; the list is
            # computed from the source tree so a new module cannot be forgotten.
            *engine_hidden_imports(root),
            # The ASR adapter imports sherpa-onnx lazily, so static analysis
            # cannot see it. Without its native libraries the packaged engine
            # pauses on every transcription while the dev engine passes.
            # Collect the modules, libraries and data separately rather than
            # with ``--collect-all``: that flag defaults to
            # ``include_py_files=True`` and copies every ``sherpa_onnx/*.py``
            # beside the copy already frozen into the PYZ archive, which the
            # audit rejects (``check_forbidden``: any ``.py`` under ``sidecar/``).
            "--collect-submodules",
            "sherpa_onnx",
            "--collect-binaries",
            "sherpa_onnx",
            "--collect-data",
            "sherpa_onnx",
            # ``engine/transly_engine/ocr/detect.py`` imports onnxruntime lazily
            # (``_import("onnxruntime")``), so static analysis misses it; without
            # it every image-URL OCR Job dies at ``detect_text`` in the package
            # while the dev engine passes. Collect the modules and native
            # libraries only: ``--collect-all`` also drags in
            # ``onnxruntime/transformers`` sources and the ``datasets`` fixtures,
            # which the audit rejects (``audit-package.py`` ``check_forbidden``:
            # any ``.py`` under ``sidecar/``, a ``models`` directory, a ``.onnx``
            # weight).
            "--hidden-import",
            "onnxruntime",
            "--hidden-import",
            "onnxruntime.capi._pybind_state",
            "--collect-binaries",
            "onnxruntime",
            "--collect-binaries",
            "pypdfium2_raw",
            "--collect-data",
            "pypdfium2_raw",
            "--collect-data",
            "pypdfium2",
            "--collect-data",
            "pdfminer",
            str(root / "engine" / "entry.py"),
        ],
        env=env,
    )
    engine_dir = distpath / "transly-engine"
    executable = engine_dir / ("transly-engine.exe" if sys.platform == "win32" else "transly-engine")
    if not executable.is_file():
        raise build.BuildError(f"PyInstaller did not produce {executable}")
    internal = engine_dir / "_internal"
    if not internal.is_dir() or not any(internal.iterdir()):
        raise build.BuildError("PyInstaller onedir has no _internal contents")
    stage_fonts(root, internal)
    build.assert_native_arch(executable)
    # Ad-hoc sign the engine here, not only the finished .app. `tauri dev`
    # copies this directory into target/<profile>/ and runs it unsigned; macOS
    # then SIGKILLs it on the first unsigned page (SIGKILL, CODESIGNING /
    # Invalid Page) as soon as a stage loads a dylib, which looks like an
    # engine crash with no diagnostics.
    sign_engine(engine_dir)
    return resources


def sign_engine(engine_dir: Path) -> None:
    if sys.platform != "darwin":
        return
    executable = engine_dir / "transly-engine"
    run(["codesign", "--force", "--deep", "--sign", "-", str(executable)])


def stage_fonts(root: Path, internal: Path) -> None:
    """Copy the bundled CJK font + OFL license into the engine resources.

    ``assets/fonts/`` holds the license record and manifest; the font binary
    (Source Han Sans/Serif, OFL-1.1) is copied there at package time and travels
    with every copy. The engine resolves the font from ``_internal/fonts``, so
    the OFL attribution text always ships next to the binary. The staging is
    additive: an absent binary is not an error, it makes the packaged engine
    classify a missing font as a pause instead of typesetting tofu.
    """

    source = root / "assets" / "fonts"
    if not source.is_dir():
        raise build.BuildError(f"{source} is missing; run the fonts manifest first")
    destination = internal / "fonts"
    destination.mkdir(parents=True, exist_ok=True)
    for path in source.iterdir():
        if path.is_file():
            shutil.copy2(path, destination / path.name)
    if not (destination / "OFL-1.1.txt").is_file():
        raise build.BuildError("the bundled font must travel with its OFL-1.1 license")


def verify_frontend_layout(root: Path) -> None:
    config = json.loads((root / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))
    frontend_dist = (root / "src-tauri" / config["build"]["frontendDist"]).resolve()
    resources = (root / "build" / "desktop-resources").resolve()
    if resources == frontend_dist or frontend_dist in resources.parents or resources in frontend_dist.parents:
        raise build.BuildError(
            "frontendDist and desktop-resources must stay separate; "
            "the frontend build must not clear the sidecar staging"
        )
    if not (root / "frontend" / "package.json").is_file():
        raise build.PrerequisiteError("frontend/package.json is missing")


def backend_name(platform_name: str) -> str:
    return "metal" if platform_name == "darwin" else "vulkan"


def tauri_bundles(platform_name: str) -> str:
    """The Tauri bundle target the acceptance path installs.

    macOS ships the ``.app``; Windows acceptance installs the NSIS currentUser
    installer, so ``--bundles app`` would produce an artifact ``find_package``
    never accepts.
    """
    return "app" if platform_name == "darwin" else "nsis"


def validate_backend_set(runtime: build.RuntimeInfo | None, platform_name: str, profile: str) -> None:
    if runtime is None:
        # A release package ships no llama.cpp runtime (issue #121); the app
        # links to the pinned release instead. Only the smoke profile stages one.
        if profile != "smoke":
            return
        raise build.BuildError("no llama backend was staged")
    if not runtime.backend_names:
        raise build.BuildError("no llama backend was staged")
    primary = backend_name(platform_name)
    if primary not in runtime.backend_names:
        raise build.BuildError(
            f"the {profile} package needs the {primary} backend next to cpu; "
            f"found {list(runtime.backend_names)}"
        )


def tauri_build(root: Path, platform_name: str, *, arch: str, build_id: str) -> None:
    env = os.environ.copy()
    env.update(TRANSLY_BUILD_ID=build_id, TRANSLY_BUILD_PLATFORM=platform_name, TRANSLY_BUILD_ARCH=arch)
    for key in (
        "APPLE_CERTIFICATE",
        "APPLE_CERTIFICATE_PASSWORD",
        "APPLE_ID",
        "APPLE_PASSWORD",
        "APPLE_TEAM_ID",
        "APPLE_API_KEY",
        "APPLE_API_ISSUER",
        "APPLE_API_KEY_PATH",
        "APPLE_SIGNING_IDENTITY",
    ):
        env.pop(key, None)
    local_tauri = root / "frontend" / "node_modules" / ".bin" / "tauri"
    bundles = tauri_bundles(platform_name)
    attempts = []
    if local_tauri.is_file():
        attempts.append(
            ([str(local_tauri), "--version"], [str(local_tauri), "build", "--bundles", bundles])
        )
    attempts += [
        (["pnpm", "tauri", "--version"], ["pnpm", "tauri", "build", "--bundles", bundles]),
        (["cargo", "tauri", "--version"], ["cargo", "tauri", "build", "--bundles", bundles]),
        (["tauri", "--version"], ["tauri", "build", "--bundles", bundles]),
    ]
    for probe, command in attempts:
        try:
            run(probe)
        except (CommandError, build.PrerequisiteError):
            continue
        run(command, env=env)
        return
    raise build.PrerequisiteError(
        "no Tauri 2 CLI is installed; install @tauri-apps/cli in frontend/ or run "
        "`cargo install tauri-cli --version '^2'` before packaging"
    )


def find_package(root: Path, platform_name: str, version: str) -> Path:
    if platform_name == "darwin":
        candidates = [
            root / "target" / "release" / "bundle" / "macos" / "Transly.app",
            root / "src-tauri" / "target" / "release" / "bundle" / "macos" / "Transly.app",
        ]
        for candidate in candidates:
            if candidate.is_dir():
                return candidate
        raise build.BuildError(
            "Tauri build finished but Transly.app was not found in target/ or src-tauri/target/"
        )
    candidates = list((root / "target" / "release" / "bundle" / "nsis").glob("Transly_*_x64-setup.exe"))
    candidates += list(
        (root / "src-tauri" / "target" / "release" / "bundle" / "nsis").glob(
            "Transly_*_x64-setup.exe"
        )
    )
    for candidate in candidates:
        if version in candidate.name:
            return candidate
    raise build.BuildError(
        "Tauri build finished but the NSIS currentUser installer was not found; "
        "the Windows acceptance path installs the package before the audit runs"
    )


def restore_resource_symlinks(staged: Path, app_resources: Path) -> int:
    """Re-create the resource symlinks Tauri's copy turned into content or dropped.

    Tauri walks the staged tree and copies each entry by content, which splits
    two ways for a link:

    - A link whose target is a file is copied as the target's bytes, so each
      collected dylib ships twice. In the 0.1.17 macOS package that was ~45 MB
      per build, including a second 29 MB `libonnxruntime.dylib`.
    - A link whose target is a directory is skipped outright, because the walk
      reports it as a directory and never descends. That is how
      `Python.framework/Versions/Current` vanished from the 0.1.27 macOS package
      while the top-level `Python` link still pointed through it: the restored
      link dangled, and `xattr -cr` aborted the build on it.

    A link is therefore only restored when the path it resolves to also exists
    in the copy, and directory links are restored too, deepest first, so the
    link a nested link resolves through is already there. Anything else keeps
    the copy's content, never a link that cannot resolve. It must run before
    signing: the signature covers every resource entry.
    """

    if not app_resources.is_dir():
        return 0
    staged_root = staged.resolve()
    links = [path for path in staged_root.rglob("*") if path.is_symlink()]
    restored = 0
    for link in sorted(links, key=lambda path: len(path.parts), reverse=True):
        resolved = link.resolve()
        if not resolved.exists():
            continue
        try:
            relative = resolved.relative_to(staged_root)
        except ValueError:
            # Points outside the staged tree: the copy holds the content, and a
            # link to a path the package does not carry would not resolve.
            continue
        if not (app_resources / relative).exists():
            continue
        copied = app_resources / link.relative_to(staged_root)
        target = os.readlink(link)
        if os.path.isabs(target):
            # An absolute link would point into the staging directory the
            # package is built from; keep it inside the copy.
            target = os.path.relpath(resolved, copied.parent)
        if copied.is_symlink() and os.readlink(copied) == target:
            continue
        if copied.is_dir() and not copied.is_symlink():
            shutil.rmtree(copied)
        elif copied.is_symlink() or copied.exists():
            copied.unlink()
        copied.parent.mkdir(parents=True, exist_ok=True)
        copied.symlink_to(target)
        restored += 1
    verify_resource_links(app_resources)
    return restored


def verify_resource_links(app_resources: Path) -> None:
    """Refuse a package whose resource link points at nothing.

    A dangling link survives `codesign` and surfaces at `xattr -cr` or at the
    first load, far from the copy that caused it. The packager is the only
    place that can say which link and what it expected.
    """

    for path in sorted(app_resources.rglob("*")):
        if path.is_symlink() and not path.exists():
            raise build.BuildError(
                f"resource link {path.relative_to(app_resources)} points at "
                f"{os.readlink(path)}, which the package does not contain"
            )


def ad_hoc_sign(app: Path) -> None:
    run(["xattr", "-cr", str(app)])
    resources = app / "Contents" / "Resources"
    for path in sorted(resources.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        if not build.is_macho(path):
            continue
        run(["codesign", "--force", "--sign", "-", str(path)])
    engine = resources / "sidecar" / "transly-engine" / "transly-engine"
    if not engine.is_file():
        raise build.BuildError(f"packaged engine is missing at {engine}")
    run(
        [
            "codesign",
            "--force",
            "--sign",
            "-",
            "--identifier",
            "com.transly.app.engine",
            "-r=designated => identifier \"com.transly.app.engine\"",
            str(engine),
        ]
    )
    bundles: list[Path] = []
    for path in resources.rglob("*"):
        if path.is_dir() and path.suffix in {".framework", ".app"}:
            bundles.append(path)
    for bundle in sorted(bundles, key=lambda item: len(item.parts), reverse=True):
        run(["codesign", "--force", "--sign", "-", str(bundle)])
    run(
        [
            "codesign",
            "--force",
            "--sign",
            "-",
            "--identifier",
            "com.transly.app",
            "-r=designated => identifier \"com.transly.app\"",
            str(app),
        ]
    )
    run(["codesign", "--verify", "--deep", "--strict", "--verbose=2", str(app)])


def align_app_minimum_os(app: Path, document: dict) -> None:
    """Never let a host smoke runtime inherit a macOS 13 compatibility claim."""
    info = app / "Contents" / "Info.plist"
    if not info.is_file():
        return
    plist = plistlib.loads(info.read_bytes())
    declared = str(plist.get("LSMinimumSystemVersion", ""))
    actual = document["minimum_os_measured"]
    if not declared or tuple(int(part) for part in declared.split(".")) < tuple(
        int(part) for part in actual.split(".")
    ):
        plist["LSMinimumSystemVersion"] = actual
        info.write_bytes(plistlib.dumps(plist, fmt=plistlib.FMT_XML))


def zip_round_trip(app: Path, artifacts: Path, variant: str) -> tuple[Path, str]:
    """Package the signed ``.app`` into a variant-stamped zip the audit round-trips.

    A and B are distinct builds of the same product; each keeps its own archive
    so the frozen manifest can record two paths and two digests that both exist
    on disk. ``ditto -c -k --keepParent`` preserves the bundle exactly (symlinks,
    signatures, resource forks) where a plain ``zip`` would not.
    """
    artifacts.mkdir(parents=True, exist_ok=True)
    archive = artifacts / f"Transly-{variant}.zip"
    run(["ditto", "-c", "-k", "--keepParent", str(app), str(archive)])
    if not archive.is_file():
        raise build.BuildError(f"ditto did not produce {archive.name}")
    digest = build.sha256_file(archive)
    return archive, digest


def write_artifact_manifest(
    document: dict, artifacts: Path, archive: Path, digest: str, variant: str
) -> Path:
    """The external package-manifest.json: build manifest + artifact identity.

    ``manifest_digest`` binds the external manifest to the exact build-manifest
    bytes the package carries, so the compatibility check can reject a crafted
    manifest that points the artifact hash at a different build.
    """
    artifact = dict(document)
    artifact["artifact_name"] = archive.name
    artifact["artifact_sha256"] = digest
    artifact["manifest_digest"] = (
        "sha256:" + build.sha256_file(ROOT / "build" / "desktop-resources" / "build-manifest.json")
    )
    artifacts.mkdir(parents=True, exist_ok=True)
    path = artifacts / f"package-manifest-{variant}.json"
    path.write_text(json.dumps(artifact, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="host target triple (or 'host')")
    parser.add_argument("--profile", choices=("smoke", "release"), default="smoke")
    parser.add_argument("--variant", choices=("A", "B"), default="A", help="stamp the release artifact A or B")
    parser.add_argument("--python", help="CPython 3.12 interpreter")
    parser.add_argument("--llama-source", type=Path, help="validated runtime tree containing <backend>/llama-server")
    parser.add_argument("--no-sign", action="store_true", help="skip ad-hoc signing")
    args = parser.parse_args(argv)

    try:
        target, platform_name, arch = build.resolve_target(args.target)
        verify_frontend_layout(ROOT)
        interpreter = python_312(args.python)
        python = ensure_build_venv(ROOT, interpreter)
        install_build_lock(ROOT, python)
        resources = build_sidecar(ROOT, python)
        runtime = build.stage_runtime(
            ROOT,
            resources / "runtime" / "llama",
            backend=backend_name(platform_name),
            llama_source=args.llama_source,
            bundle_runtime=args.profile == "smoke",
        )
        validate_backend_set(runtime, platform_name, args.profile)
        document = build.manifest(
            ROOT,
            profile=args.profile,
            target_platform=platform_name,
            arch=arch,
            runtime=runtime,
            resources=resources,
        )
        committed, staged = build.write_manifests(ROOT, document)
        if runtime is not None and not runtime.compatible_with_floor:
            print(
                f"warning: staged llama runtime needs macOS {runtime.minimum_os}, "
                f"above the {document['minimum_os']} schema floor; "
                "the manifest records the measured minimum and this package does "
                "not claim the macOS 13 floor",
                file=sys.stderr,
            )
        tauri_build(ROOT, platform_name, arch=arch, build_id=document["build_id"])
        package = find_package(ROOT, platform_name, document["version"])
        restore_resource_symlinks(resources, package / "Contents" / "Resources")
        if platform_name == "darwin":
            align_app_minimum_os(package, document)
            if not args.no_sign:
                ad_hoc_sign(package)
        artifact = None
        artifact_digest = None
        artifact_manifest = None
        if args.profile == "release":
            artifacts = ROOT / "artifacts"
            if platform_name == "darwin":
                archive, artifact_digest = zip_round_trip(package, artifacts, args.variant)
                artifact = archive
                artifact_manifest = write_artifact_manifest(
                    document, artifacts, archive, artifact_digest, args.variant
                )
            elif platform_name == "windows":
                # The NSIS installer is already a single artifact; stamp its digest
                # into the external manifest without a zip round-trip.
                artifact = package
                artifact_digest = build.sha256_file(package)
                artifact_manifest = write_artifact_manifest(
                    document, artifacts, package, artifact_digest, args.variant
                )
        summary = {
            "target": target,
            "profile": args.profile,
            "source_commit": document["source_commit"],
            "minimum_os": document["minimum_os"],
            "minimum_os_measured": document["minimum_os_measured"],
            "package": str(package),
            "manifest": str(committed),
            "staged_manifest": str(staged),
        }
        if artifact is not None:
            summary["artifact"] = str(artifact)
            summary["artifact_sha256"] = artifact_digest
            summary["artifact_manifest"] = str(artifact_manifest)
        if platform_name == "darwin":
            summary["resources"] = str(package / "Contents" / "Resources")
            summary["engine"] = str(
                package
                / "Contents"
                / "Resources"
                / "sidecar"
                / "transly-engine"
                / "transly-engine"
            )
        print(json.dumps(summary, ensure_ascii=False, indent=2))
        return 0
    except build.PrerequisiteError as error:
        print(f"prerequisite missing: {error}", file=sys.stderr)
        return 2
    except build.BuildError as error:
        print(f"package build failed: {error}", file=sys.stderr)
        return 1
    except CommandError as error:
        print(f"command failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
