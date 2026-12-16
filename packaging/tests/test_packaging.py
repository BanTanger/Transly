"""Behavior tests for the packaging and audit scripts.

Run from the repository root:
    python3 -m unittest discover -s packaging/tests -v

No test builds a real package or requires PyInstaller; resource faults use
temporary trees. The exit tests run a protocol-speaking fixture engine so the
auditor's bounded shutdown and 3s stdin-EOF contract are exercised instead of
assumed.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))

import package_build as build  # noqa: E402
import transly_macho  # noqa: E402


def load_script(name: str):
    path = ROOT / "scripts" / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


audit = load_script("audit-package")
packager = load_script("package-desktop")
dependencies = load_script("check-dependencies")


def host_names() -> tuple[str, str]:
    platform = "darwin" if sys.platform == "darwin" else "windows"
    machine = os.uname().machine if hasattr(os, "uname") else os.environ.get("PROCESSOR_ARCHITECTURE", "")
    arch = "aarch64" if machine in {"arm64", "aarch64"} else "x86_64"
    return platform, arch


def schema_floor(platform: str) -> str:
    return "13.0" if platform == "darwin" else "10.0.19045"


def highest_migration_version() -> int:
    """The newest bundled migration, read independently of the packager's parsing."""
    text = (ROOT / "crates" / "store" / "src" / "database" / "migrations.rs").read_text(
        encoding="utf-8"
    )
    versions = [int(version) for version in re.findall(r"Migration::new\(\s*(\d+)", text)]
    assert versions, "crates/store/src/database/migrations.rs declares no Migration::new"
    return max(versions)


def manifest_document(**overrides) -> dict:
    platform, arch = host_names()
    commit = build.source_state(ROOT)[0]
    schema = build.data_schema_version(ROOT)
    document = {
        "product": "Transly",
        "version": "0.1.0",
        "build_id": f"{commit[:12]}-smoke-20261205T000000Z",
        "profile": "smoke",
        "platform": platform,
        "arch": arch,
        "source_commit": commit,
        "source_dirty": False,
        "minimum_os": schema_floor(platform),
        "minimum_os_measured": schema_floor(platform),
        "protocol_version": 1,
        "data_schema_version": schema,
        "readable_schema_min": schema,
        "readable_schema_max": schema,
        "engine_version": "0.1.0",
        "llama_build": "8360 (test)",
        "backend_names": ["metal"],
        "runtime_provenance": {"source": "test"},
    }
    document.update(overrides)
    return document


def make_package(root: Path, document: dict | None = None) -> Path:
    resources = root / "Transly.app" / "Contents" / "Resources"
    name = "transly-engine.exe" if sys.platform == "win32" else "transly-engine"
    engine = resources / "sidecar" / "transly-engine" / name
    internal = engine.parent / "_internal"
    internal.mkdir(parents=True)
    native = Path("/usr/bin/true") if sys.platform != "win32" else Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"
    if sys.platform == "darwin":
        macos = root / "Transly.app" / "Contents" / "MacOS"
        macos.mkdir(parents=True)
        shutil.copy(native, macos / "Transly")
        (root / "Transly.app" / "Contents" / "Info.plist").write_bytes(
            b"""<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Transly</string>
<key>NSScreenCaptureUsageDescription</key><string>test</string>
<key>NSMicrophoneUsageDescription</key><string>test</string>
<key>NSAudioCaptureUsageDescription</key><string>test</string>
</dict></plist>"""
        )
    shutil.copy(native, engine)
    (internal / "base_library.zip").write_bytes(b"zip")
    python_library = "python312.dll" if sys.platform == "win32" else "libpython3.12.dylib"
    (internal / python_library).write_bytes(b"zip")
    # The auditor derives the expected schema from the checkout it audits, so a
    # temporary root must carry the store constant the real checkout declares.
    migrations = root / "crates" / "store" / "src" / "database" / "migrations.rs"
    migrations.parent.mkdir(parents=True, exist_ok=True)
    migrations.write_text(
        f"pub const CURRENT_SCHEMA_VERSION: i64 = {build.data_schema_version(ROOT)};\n",
        encoding="utf-8",
    )
    document = document or manifest_document()
    actual_minimum = audit.macho_minimum_os(engine)
    measured = document["minimum_os_measured"]
    if actual_minimum and audit._version_key(actual_minimum) > audit._version_key(measured):
        measured = actual_minimum
    document["minimum_os_measured"] = measured
    (resources / "build-manifest.json").write_text(json.dumps(document), encoding="utf-8")
    runtime = resources / "runtime" / "llama" / "metal"
    runtime.mkdir(parents=True)
    shutil.copy(native, runtime / ("llama-server.exe" if sys.platform == "win32" else "llama-server"))
    (runtime / "LICENSE").write_text("llama.cpp license", encoding="utf-8")
    return resources


ENGINE_TEMPLATE = """#!{python}
import json
import subprocess
import sys
import time

SLOW_EOF_SECONDS = {slow_eof}
SPAWN_CHILD = {spawn_child}
CHILD_PID_PATH = {child_pid_path!r}

if SPAWN_CHILD:
    child = subprocess.Popen(
        ["/bin/sleep", "30"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    with open(CHILD_PID_PATH, "a", encoding="utf-8") as handle:
        handle.write(str(child.pid) + "\\n")


def send(payload):
    sys.stdout.write(json.dumps(payload) + "\\n")
    sys.stdout.flush()


for line in sys.stdin.buffer:
    frame = json.loads(line)
    method = frame.get("method")
    if method in {{"engine.hello", "engine.ping"}}:
        send(
            {{
                "v": 1,
                "kind": "response",
                "request_id": frame["request_id"],
                "engine_generation": 1,
                "result": {{"state": "ready"}},
            }}
        )
    elif method == "engine.shutdown":
        send(
            {{
                "v": 1,
                "kind": "response",
                "request_id": frame["request_id"],
                "engine_generation": 1,
                "result": {{"accepted": True}},
            }}
        )
        break

if SLOW_EOF_SECONDS:
    time.sleep(SLOW_EOF_SECONDS)
"""


def make_resources(root: Path) -> Path:
    """A plain staged resource tree for checks that launch the engine.

    A fixture engine is a script. macOS treats executables inside an ``.app``
    bundle as bundle code, so the exit tests keep the fixture outside one.
    """
    resources = root / "Resources"
    internal = resources / "sidecar" / "transly-engine" / "_internal"
    internal.mkdir(parents=True)
    (internal / "base_library.zip").write_bytes(b"zip")
    return resources


def install_engine(
    resources: Path,
    *,
    slow_eof: float = 0,
    spawn_child: bool = False,
    child_pid_path: Path | None = None,
) -> Path:
    engine = resources / "sidecar" / "transly-engine" / "transly-engine"
    # Replace the copied binary instead of truncating it: a script keeps the
    # original file's ``com.apple.provenance`` attribute, and macOS stalls such
    # a script on the shebang interpreter.
    engine.unlink(missing_ok=True)
    text = ENGINE_TEMPLATE.format(
        python=sys.executable,
        slow_eof=slow_eof,
        spawn_child=spawn_child,
        child_pid_path=str(child_pid_path or engine.parent / "child.pid"),
    )
    engine.write_text(text, encoding="utf-8")
    engine.chmod(0o755)
    return engine


class TargetTests(unittest.TestCase):
    def test_host_and_alias_resolve(self) -> None:
        target, platform, arch = build.resolve_target("host")
        self.assertEqual(target, build.host_target())
        self.assertIn(platform, {"darwin", "windows"})
        self.assertIn(arch, {"aarch64", "x86_64"})

    def test_cross_target_is_rejected(self) -> None:
        with self.assertRaises(build.PrerequisiteError):
            build.resolve_target("x86_64-unknown-linux-gnu")

    def test_the_cli_rejects_an_unknown_profile(self) -> None:
        with self.assertRaises(SystemExit):
            packager.main(["--target", "host", "--profile", "staging"])


class BundleTargetTests(unittest.TestCase):
    def test_bundle_targets_follow_the_platform(self) -> None:
        self.assertEqual(packager.tauri_bundles("darwin"), "app")
        self.assertEqual(packager.tauri_bundles("windows"), "nsis")

    def test_the_windows_build_asks_tauri_for_nsis(self) -> None:
        recorded: list[list[str]] = []

        def fake_run(command, **kwargs):
            recorded.append(list(command))
            if "build" in command:
                self.assertEqual(kwargs["env"]["TRANSLY_BUILD_ID"], "test-build")
                self.assertEqual(kwargs["env"]["TRANSLY_BUILD_PLATFORM"], "windows")
                self.assertEqual(kwargs["env"]["TRANSLY_BUILD_ARCH"], "x86_64")
            return ""

        with mock.patch.object(packager, "run", side_effect=fake_run):
            packager.tauri_build(ROOT, "windows", arch="x86_64", build_id="test-build")
        build_commands = [command for command in recorded if "build" in command]
        self.assertTrue(build_commands)
        for command in build_commands:
            self.assertEqual(command[-2:], ["--bundles", "nsis"])


class HomebrewTests(unittest.TestCase):
    def test_prefixes_follow_the_host_architecture(self) -> None:
        self.assertEqual(build.arch_homebrew_prefix("arm64"), Path("/opt/homebrew"))
        self.assertEqual(build.arch_homebrew_prefix("x86_64"), Path("/usr/local"))
        with self.assertRaises(build.PrerequisiteError):
            build.arch_homebrew_prefix("riscv64")

    def test_an_explicit_prefix_must_contain_brew(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            prefix = Path(directory)
            (prefix / "bin").mkdir()
            (prefix / "bin" / "brew").write_text("#!/bin/sh\n", encoding="utf-8")
            with mock.patch.dict(os.environ, {"HOMEBREW_PREFIX": str(prefix)}):
                with mock.patch.object(build.shutil, "which", return_value=None):
                    self.assertEqual(build.homebrew_prefix(), prefix)

    def test_no_homebrew_evidence_is_an_error_not_an_arm_guess(self) -> None:
        missing = Path(tempfile.gettempdir()) / "transly-no-homebrew-here"
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("HOMEBREW_PREFIX", None)
            with mock.patch.object(build.shutil, "which", return_value=None):
                with mock.patch.object(build, "arch_homebrew_prefix", return_value=missing):
                    with self.assertRaises(build.PrerequisiteError) as raised:
                        build.homebrew_prefix()
                    self.assertIn("no Homebrew installation", str(raised.exception))


class LlamaProbeTests(unittest.TestCase):
    def test_a_hanging_version_probe_is_a_build_error(self) -> None:
        with mock.patch.object(
            build.subprocess,
            "run",
            side_effect=subprocess.TimeoutExpired(
                cmd="llama-server", timeout=build.LLAMA_PROBE_TIMEOUT
            ),
        ):
            with self.assertRaises(build.BuildError) as raised:
                build.llama_build(Path("/nonexistent/llama-server"))
        self.assertIn("did not answer", str(raised.exception))

    def test_the_probe_retries_once_after_a_cold_metal_compile(self) -> None:
        calls = {"n": 0}

        def flaky_run(command, **kwargs):
            calls["n"] += 1
            if calls["n"] == 1:
                raise subprocess.TimeoutExpired(
                    cmd="llama-server", timeout=build.LLAMA_PROBE_TIMEOUT
                )
            return subprocess.CompletedProcess(
                command, 0, stdout="version: 8360 (559646472)\n", stderr=""
            )

        with mock.patch.object(build.subprocess, "run", side_effect=flaky_run):
            self.assertEqual(
                build.llama_build(Path("/nonexistent/llama-server")),
                "8360 (559646472)",
            )
        self.assertEqual(calls["n"], 2)


class BuildLockTests(unittest.TestCase):
    """The frozen engine must ship every module the registry imports at startup.

    A lock that pinned only jsonschema built a sidecar whose `_internal/` had no
    numpy; the pipeline registry imports it while building its table, so every
    `engine.run` answered ENGINE_CRASHED. These tests bind the lock to the
    engine's real import surface, not to one hand-picked package.
    """

    RUNTIME_DEPENDENCIES = (
        "lxml",
        "numpy",
        "onnxruntime",
        "pdfplumber",
        "pillow",
        "pypdf",
        "pypdfium2",
        "reportlab",
        "sherpa-onnx",
        "trafilatura",
        "yt-dlp",
    )

    # The SPA renderer drives the installed Chrome/Edge over the DevTools
    # Protocol. Playwright's Python client would drag its ~150 MB Node driver
    # into the sidecar even when it reuses the system browser, so neither the
    # declaration nor a pin may come back.
    EXCLUDED_RUNTIMES = ("playwright", "greenlet", "pyee")

    ENGINE = ROOT / "engine"

    def test_lock_pins_every_artifact_with_a_hash(self) -> None:
        lock = (self.ENGINE / "requirements-build.lock").read_text(encoding="utf-8")
        self.assertIn("pyinstaller==6.22.3", lock)
        self.assertIn("jsonschema==4.25.1", lock)
        self.assertEqual(dependencies.check_engine_lock(self.ENGINE), [])

    def test_lock_pins_every_runtime_dependency_the_engine_imports(self) -> None:
        declared = {item.name for item in dependencies.packaged_requirements(self.ENGINE)}
        for name in self.RUNTIME_DEPENDENCIES:
            with self.subTest(dependency=name):
                self.assertIn(name, declared, f"{name} is not declared by engine/pyproject.toml")

    def test_dependency_gate_rejects_missing_wrong_or_unhashed_pdf_pins(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            engine = Path(directory)
            shutil.copy(self.ENGINE / "pyproject.toml", engine)
            lock = (self.ENGINE / "requirements-build.lock").read_text(encoding="utf-8")
            for original, replacement, failure in (
                ("pypdf==", "unrelated==", "missing cross-platform pin for pypdf"),
                ("pypdf==", "pypdf==0.", "outside pypdf"),
                ("pypdf==", "pypdf==7.2.0\nunrelated==", "pypdf needs valid SHA-256 hashes"),
            ):
                with self.subTest(failure=failure):
                    (engine / "requirements-build.lock").write_text(
                        lock.replace(original, replacement), encoding="utf-8"
                    )
                    self.assertIn(failure, "\n".join(dependencies.check_engine_lock(engine)))

    def test_the_bundled_automation_driver_stays_out(self) -> None:
        """A browser driver is ~150 MB of the sidecar and buys nothing.

        The renderer launches the installed Chrome/Edge over the DevTools
        Protocol, so a Playwright pin (and its greenlet/pyee closure) is either
        dead weight or a second renderer nobody uses.
        """

        pins = packager.locked_names(self.ENGINE / "requirements-build.lock")
        declared = {item.name for item in dependencies.packaged_requirements(self.ENGINE)}
        for name in self.EXCLUDED_RUNTIMES:
            with self.subTest(dependency=name):
                self.assertNotIn(name, pins, f"{name} must not be pinned in requirements-build.lock")
                self.assertNotIn(name, declared, f"{name} must not be declared by engine/pyproject.toml")


class BuildSidecarTests(unittest.TestCase):
    """The packaged sidecar must collect every lazily imported native runtime.

    PyInstaller's static analysis cannot see ``import onnxruntime`` inside the
    OCR detector, so the engine names that module as a hidden import and carries
    its native libraries. It must not use ``--collect-all onnxruntime``: that
    also copies ``transformers`` sources and ``datasets`` fixtures, which the
    package audit rejects (issue #77).
    """

    def test_the_sidecar_collects_the_native_runtimes(self) -> None:
        calls: list[list[str]] = []

        def fake_run(argv, *args, **kwargs):
            calls.append(list(argv))
            # Materialise the onedir PyInstaller would have produced, so
            # build_sidecar's own checks pass without invoking PyInstaller.
            dist = Path(argv[argv.index("--distpath") + 1])
            engine_dir = dist / "transly-engine"
            executable = engine_dir / (
                "transly-engine.exe" if sys.platform == "win32" else "transly-engine"
            )
            executable.parent.mkdir(parents=True, exist_ok=True)
            executable.write_text("", encoding="utf-8")
            internal = engine_dir / "_internal"
            internal.mkdir(exist_ok=True)
            (internal / "marker").write_text("", encoding="utf-8")
            return ""

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "engine").mkdir()
            (root / "engine" / "entry.py").write_text("", encoding="utf-8")
            with (
                mock.patch.object(packager, "run", fake_run),
                mock.patch.object(packager, "stage_fonts"),
                mock.patch.object(packager, "sign_engine"),
                mock.patch.object(packager.build, "assert_native_arch"),
            ):
                packager.build_sidecar(root, Path(sys.executable))

        argv = calls[0]

        def values(flag: str) -> list[str]:
            return [argv[index + 1] for index, arg in enumerate(argv) if arg == flag]

        self.assertIn("sherpa_onnx", values("--collect-submodules"))
        self.assertIn("sherpa_onnx", values("--collect-binaries"))
        # `--collect-all` would ship `sherpa_onnx/*.py` beside the frozen copy.
        self.assertNotIn("sherpa_onnx", values("--collect-all"))
        self.assertNotIn("onnxruntime", values("--collect-all"))
        self.assertIn("onnxruntime", values("--hidden-import"))
        self.assertIn("onnxruntime.capi._pybind_state", values("--hidden-import"))
        self.assertIn("onnxruntime", values("--collect-binaries"))
        self.assertIn("pypdfium2_raw", values("--collect-binaries"))
        for module in ("pypdfium2_raw", "pypdfium2", "pdfminer"):
            self.assertIn(module, values("--collect-data"))


class BundleWeightTests(unittest.TestCase):
    """Weight is gated: the two ways 0.1.17 grew have their own failure text."""

    @staticmethod
    def weight(resources: Path, *, budget: int = audit.RESOURCE_BUDGET_BYTES) -> audit.Report:
        report = audit.Report()
        audit.check_bundle_weight(resources, report, budget=budget)
        return report

    def test_a_plain_tree_is_within_budget(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            (resources / "sidecar").mkdir()
            (resources / "sidecar" / "transly-engine").write_bytes(b"binary")
            report = self.weight(resources)
            self.assertEqual(report.failures, [])
            self.assertTrue(any("within budget" in note for note in report.notes))

    def test_a_tree_over_the_ceiling_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            (resources / "payload.bin").write_bytes(b"x" * 2048)
            report = self.weight(resources, budget=1024)
            self.assertTrue(any("ceiling" in failure for failure in report.failures))

    def test_a_bundled_automation_driver_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            (resources / "sidecar" / "playwright" / "driver").mkdir(parents=True)
            report = self.weight(resources)
            self.assertTrue(
                any("browser-automation driver" in failure for failure in report.failures)
            )

    def test_a_library_shipped_twice_fails(self) -> None:
        # Tauri dereferenced PyInstaller's symlink, so a 29 MB dylib shipped
        # twice. Identical bytes are the only reliable signal.
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            (resources / "sidecar" / "lib").mkdir(parents=True)
            payload = b"d" * (audit.DUPLICATE_LIBRARY_MIN_BYTES + 1)
            (resources / "libonnxruntime.dylib").write_bytes(payload)
            (resources / "sidecar" / "lib" / "libonnxruntime.dylib").write_bytes(payload)
            report = self.weight(resources)
            self.assertTrue(
                any("packaged 2 times" in failure for failure in report.failures)
            )

    def test_a_link_is_not_a_duplicate(self) -> None:
        # The fix is a symlink, so the check must count disk copies, not targets.
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            (resources / "sidecar" / "lib").mkdir(parents=True)
            target = resources / "sidecar" / "lib" / "libonnxruntime.dylib"
            target.write_bytes(b"d" * (audit.DUPLICATE_LIBRARY_MIN_BYTES + 1))
            (resources / "libonnxruntime.dylib").symlink_to("sidecar/lib/libonnxruntime.dylib")
            report = self.weight(resources)
            self.assertEqual(report.failures, [])


class BuildVenvSyncTests(unittest.TestCase):
    """`.venv-build` outlives the lock, so a removed pin must leave the venv.

    The installed Playwright copy survived its removal from the lock and
    PyInstaller collected it again: 154 MB of browser driver back in the
    sidecar the lock no longer declares.
    """

    def test_only_unlocked_distributions_are_stale(self) -> None:
        stale = packager.stale_distributions(
            ["pip", "setuptools", "wheel", "Playwright", "greenlet", "PyInstaller_Hooks_Contrib"],
            {"pyinstaller-hooks-contrib", "trafilatura"},
        )
        self.assertEqual(stale, ["greenlet", "playwright"])

    def test_a_lock_name_matches_its_installed_spelling(self) -> None:
        # The lock writes `sherpa-onnx`/`pyinstaller-hooks-contrib`; pip reports
        # the same distributions and they must not be uninstalled as stale.
        self.assertEqual(
            packager.stale_distributions(
                ["sherpa_onnx", "PyInstaller-hooks-contrib"],
                packager.locked_names(ROOT / "engine" / "requirements-build.lock"),
            ),
            [],
        )

    def test_the_build_lock_lists_the_runtimes_the_sidecar_needs(self) -> None:
        names = packager.locked_names(ROOT / "engine" / "requirements-build.lock")
        for name in ("pyinstaller", "sherpa-onnx", "onnxruntime", "trafilatura"):
            with self.subTest(dependency=name):
                self.assertIn(name, names)


def tauri_copy(staged: Path, resources: Path) -> None:
    """Reproduce `tauri-bundler`'s resource copy over a staged tree.

    Its walk copies each regular file and each link-to-file by content, and
    skips a link-to-directory outright because it reports the entry as a
    directory and never descends into it. Every restore test starts from this
    copy instead of a hand-built tree, so the case Tauri actually produces is
    the case under test.
    """

    for root, directories, files in os.walk(staged, followlinks=False):
        source_root = Path(root)
        target_root = resources / source_root.relative_to(staged)
        target_root.mkdir(parents=True, exist_ok=True)
        for name in directories + files:
            source = source_root / name
            if source.is_symlink():
                if source.is_dir():
                    continue
                (target_root / name).write_bytes(source.read_bytes())
            elif source.is_file():
                shutil.copyfile(source, target_root / name)


class ResourceSymlinkTests(unittest.TestCase):
    """Tauri copies a resource by content, so a dylib link ships as a second copy.

    PyInstaller keeps one copy of each collected dylib and links it at the
    onedir root; the packaged app carried both the file and its dereferenced
    duplicate. Restoring the link is what removes the duplicate. The same copy
    drops a link-to-directory, which left the framework's top-level link
    dangling in the 0.1.27 macOS package.
    """

    def test_a_dereferenced_link_is_restored(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            staged = Path(directory) / "staged"
            (staged / "pkg" / "lib").mkdir(parents=True)
            (staged / "pkg" / "lib" / "libx.dylib").write_bytes(b"dylib-bytes")
            (staged / "libx.dylib").symlink_to("pkg/lib/libx.dylib")

            resources = Path(directory) / "app"
            (resources / "pkg" / "lib").mkdir(parents=True)
            (resources / "pkg" / "lib" / "libx.dylib").write_bytes(b"dylib-bytes")
            (resources / "libx.dylib").write_bytes(b"dylib-bytes")

            restored = packager.restore_resource_symlinks(staged, resources)

            self.assertEqual(restored, 1)
            self.assertTrue((resources / "libx.dylib").is_symlink())
            self.assertEqual(os.readlink(resources / "libx.dylib"), "pkg/lib/libx.dylib")
            self.assertEqual((resources / "libx.dylib").read_bytes(), b"dylib-bytes")

    def test_a_package_without_resource_symlinks_is_untouched(self) -> None:
        # Windows packages are a directory whose files PyInstaller copies; there
        # is no link to restore and nothing may be rewritten.
        with tempfile.TemporaryDirectory() as directory:
            staged = Path(directory) / "staged"
            staged.mkdir()
            (staged / "libx.dll").write_bytes(b"dll-bytes")
            resources = Path(directory) / "app"
            resources.mkdir()
            (resources / "libx.dll").write_bytes(b"dll-bytes")

            self.assertEqual(packager.restore_resource_symlinks(staged, resources), 0)
            self.assertFalse((resources / "libx.dll").is_symlink())


    def test_a_link_the_copy_cannot_resolve_keeps_its_content(self) -> None:
        # An absolute link into the build venv: the staged tree has the target,
        # the package does not carry it, so the copied bytes are the only copy
        # and a link would dangle.
        with tempfile.TemporaryDirectory() as directory:
            staged = Path(directory) / "staged"
            staged.mkdir()
            outside = Path(directory) / "outside"
            outside.write_bytes(b"outside-bytes")
            (staged / "libx.dylib").symlink_to(outside)

            resources = Path(directory) / "app"
            resources.mkdir()
            (resources / "libx.dylib").write_bytes(b"outside-bytes")

            self.assertEqual(packager.restore_resource_symlinks(staged, resources), 0)
            self.assertFalse((resources / "libx.dylib").is_symlink())
            self.assertEqual((resources / "libx.dylib").read_bytes(), b"outside-bytes")

    def test_a_directory_link_the_copy_skipped_is_restored(self) -> None:
        # PyInstaller's framework layout links `Versions/Current` at the version
        # directory and the top-level `Python` link at `Versions/Current/Python`.
        # Tauri's walk drops the directory link, so restoring the top-level link
        # alone produced a dangling `Python.framework/Python` that aborted
        # `xattr -cr` in the 0.1.27 macOS release build.
        with tempfile.TemporaryDirectory() as directory:
            staged = Path(directory) / "staged"
            framework = staged / "_internal" / "Python.framework"
            (framework / "Versions" / "3.12").mkdir(parents=True)
            (framework / "Versions" / "3.12" / "Python").write_bytes(b"framework-bytes")
            (framework / "Versions" / "Current").symlink_to("3.12")
            (framework / "Python").symlink_to("Versions/Current/Python")

            resources = Path(directory) / "app"
            tauri_copy(staged, resources)
            copied = resources / "_internal" / "Python.framework"
            self.assertFalse((copied / "Versions" / "Current").exists())
            self.assertFalse((copied / "Python").is_symlink())

            restored = packager.restore_resource_symlinks(staged, resources)

            self.assertEqual(restored, 2)
            self.assertTrue((copied / "Versions" / "Current").is_symlink())
            self.assertTrue((copied / "Python").is_symlink())
            self.assertEqual((copied / "Python").read_bytes(), b"framework-bytes")
            packager.verify_resource_links(resources)

    def test_a_package_whose_link_dangles_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory) / "app"
            resources.mkdir()
            (resources / "Python").symlink_to("Versions/Current/Python")

            with self.assertRaises(build.BuildError):
                packager.verify_resource_links(resources)


class ManifestTests(unittest.TestCase):
    def runtime(self, minimum: str, compatible: bool) -> build.RuntimeInfo:
        return build.RuntimeInfo(
            backend_names=("metal",),
            llama_build="8360 (test)",
            source="test",
            compatible_with_floor=compatible,
            minimum_os=minimum,
            notices=("LICENSE",),
        )

    def test_manifest_binds_the_source_and_discloses_the_measured_minimum(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            document = build.manifest(
                ROOT,
                profile="smoke",
                target_platform="darwin",
                arch="aarch64",
                runtime=self.runtime("26.0", False),
                resources=Path(directory),
            )
            commit, dirty = build.source_state(ROOT)
            self.assertEqual(document["source_commit"], commit)
            self.assertEqual(document["source_dirty"], dirty)
            self.assertTrue(document["build_id"].startswith(commit[:12]))
            self.assertEqual(document["minimum_os"], "13.0")
            self.assertEqual(document["minimum_os_measured"], "26.0")
            self.assertFalse(document["runtime_provenance"]["compatible_with_target_floor"])

    def test_manifest_refuses_an_unknown_profile(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(build.BuildError):
                build.manifest(
                    ROOT,
                    profile="staging",
                    target_platform="darwin",
                    arch="aarch64",
                    runtime=self.runtime("13.0", True),
                    resources=Path(directory),
                )

    def test_manifest_refuses_a_platform_outside_the_schema(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(build.BuildError):
                build.manifest(
                    ROOT,
                    profile="smoke",
                    target_platform="linux",
                    arch="aarch64",
                    runtime=self.runtime("13.0", True),
                    resources=Path(directory),
                )

    def test_the_built_manifest_passes_the_auditor(self) -> None:
        commit = build.source_state(ROOT)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # A dirty checkout is rejected by the auditor, so pin the source
            # state this fixture represents instead of the developer's tree.
            with mock.patch.object(build, "source_state", return_value=(commit, False)):
                document = build.manifest(
                    ROOT,
                    profile="smoke",
                    target_platform=host_names()[0],
                    arch=host_names()[1],
                    runtime=self.runtime("26.0", False),
                    resources=root / "empty",
                )
            make_package(root, document)
            report = AuditResourceTests.check(root)
            self.assertEqual(report.failures, [])

    def test_the_manifest_schema_matches_the_highest_migration(self) -> None:
        expected = highest_migration_version()
        commit = build.source_state(ROOT)[0]
        with tempfile.TemporaryDirectory() as directory:
            with mock.patch.object(build, "source_state", return_value=(commit, False)):
                document = build.manifest(
                    ROOT,
                    profile="smoke",
                    target_platform=host_names()[0],
                    arch=host_names()[1],
                    runtime=self.runtime("26.0", False),
                    resources=Path(directory) / "empty",
                )
        self.assertEqual(
            (
                document["data_schema_version"],
                document["readable_schema_min"],
                document["readable_schema_max"],
            ),
            (expected, expected, expected),
            "the manifest schema must name the newest bundled migration",
        )

    def test_a_store_without_the_schema_constant_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            database = root / "crates" / "store" / "src" / "database"
            database.mkdir(parents=True)
            (database / "migrations.rs").write_text(
                "pub const SCHEMA_CEILING: i64 = 5;\n", encoding="utf-8"
            )
            with self.assertRaisesRegex(build.BuildError, "CURRENT_SCHEMA_VERSION"):
                build.data_schema_version(root)


class AuditResourceTests(unittest.TestCase):
    @staticmethod
    def check(root: Path, *, expected_commit: str | None = None) -> audit.Report:
        report = audit.Report()
        with mock.patch.object(audit, "verify_bundle_signature"):
            audit.check_resources(
                root / "Transly.app",
                root,
                report,
                expected_commit=expected_commit or build.source_state(ROOT)[0],
            )
        return report

    def test_clean_minimal_layout_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            self.assertEqual(self.check(root).failures, [])

    def test_staged_windows_resources_require_the_frozen_python_dll(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            sidecar = resources / "sidecar" / "transly-engine"
            if sys.platform != "win32":
                (sidecar / "transly-engine").rename(sidecar / "transly-engine.exe")
            dll = sidecar / "_internal" / "python312.dll"
            dll.write_bytes(b"runtime")
            with mock.patch.object(sys, "platform", "win32"):
                report = audit.Report()
                audit.check_resources(resources, root, report)
                self.assertNotIn("engine _internal has no frozen Python runtime", report.failures)
                dll.unlink()
                report = audit.Report()
                audit.check_resources(resources, root, report)
                self.assertIn("engine _internal has no frozen Python runtime", report.failures)

    def test_model_weights_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "model.gguf").write_bytes(b"x")
            self.assertTrue(any("weights" in failure for failure in self.check(root).failures))

    def test_user_data_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "transly.db").write_bytes(b"x")
            self.assertTrue(any("user data" in failure for failure in self.check(root).failures))

    def test_wal_sidecar_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "transly.db-wal").write_bytes(b"x")
            self.assertTrue(any("user data" in failure for failure in self.check(root).failures))

    def test_token_and_profile_files_are_rejected(self) -> None:
        for name in ("token.json", "profile.dat", "cookies.json", "client.p12"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                resources = make_package(root)
                (resources / name).write_text("secret", encoding="utf-8")
                failures = self.check(root).failures
                self.assertTrue(any("credential or token" in failure for failure in failures))

    def test_updater_artifact_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "latest.json").write_text("{}", encoding="utf-8")
            self.assertTrue(any("updater" in failure for failure in self.check(root).failures))

    def test_second_engine_binary_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "transly-engine").write_bytes(b"x")
            self.assertTrue(any("exactly one engine" in failure for failure in self.check(root).failures))

    def test_missing_internal_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            shutil.rmtree(resources / "sidecar" / "transly-engine" / "_internal")
            self.assertTrue(any("_internal" in failure for failure in self.check(root).failures))

    def test_protocol_mismatch_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root, manifest_document(protocol_version=9))
            self.assertTrue(any("protocol_version" in failure for failure in self.check(root).failures))

    def test_a_schema_the_store_cannot_read_is_rejected(self) -> None:
        expected = highest_migration_version()
        self.assertNotEqual(expected, 1, "the store already migrated past the old hardcoded 1")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(
                root,
                manifest_document(
                    data_schema_version=1,
                    readable_schema_min=1,
                    readable_schema_max=1,
                ),
            )
            failures = self.check(root).failures
            self.assertTrue(
                any(
                    "data_schema_version" in failure and str(expected) in failure
                    for failure in failures
                ),
                failures,
            )

    def test_minimum_os_outside_the_schema_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root, manifest_document(minimum_os="26.0", minimum_os_measured="26.0"))
            failures = self.check(root).failures
            self.assertTrue(any("outside the declared schema" in failure for failure in failures))

    def test_measured_minimum_below_the_floor_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            document = manifest_document()
            make_package(root, document)
            document["minimum_os_measured"] = "12.0"
            (root / "Transly.app" / "Contents" / "Resources" / "build-manifest.json").write_text(
                json.dumps(document), encoding="utf-8"
            )
            failures = self.check(root).failures
            self.assertTrue(any("below the declared floor" in failure for failure in failures))

    def test_a_dirty_build_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            document = manifest_document(source_dirty=True)
            document["build_id"] = f"{document['source_commit'][:12]}-dirty-smoke-20261205T000000Z"
            make_package(root, document)
            failures = self.check(root).failures
            self.assertTrue(any("source_dirty" in failure for failure in failures), failures)
            self.assertTrue(any("build_id" in failure for failure in failures), failures)

    def test_a_stale_build_id_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root, manifest_document(build_id="947b42b33ad8-dirty-smoke-20261204T164533Z"))
            failures = self.check(root).failures
            self.assertTrue(any("build_id" in failure for failure in failures), failures)

    def test_a_package_from_another_commit_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            failures = self.check(root, expected_commit="0" * 40).failures
            self.assertTrue(any("not the reviewed commit" in failure for failure in failures))

    def test_a_missing_runtime_is_allowed(self) -> None:
        # The installer no longer bundles llama-server (issue #121); the app
        # links to the pinned release instead, so a package with no runtime
        # still audits clean. A staged-but-broken runtime is still rejected.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            shutil.rmtree(resources / "runtime")
            self.assertEqual(self.check(root).failures, [])

    def test_a_backend_without_llama_server_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            (resources / "runtime" / "llama" / "metal" / "llama-server").unlink()
            self.assertTrue(any("runtime/llama" in failure for failure in self.check(root).failures))

    @unittest.skipUnless(sys.platform == "darwin", "codesign is macOS only")
    def test_an_unsigned_app_fails_signature_verification(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            report = audit.Report()
            audit.verify_bundle_signature(root / "Transly.app", report)
            self.assertTrue(any("signature does not verify" in failure for failure in report.failures))


class AuditConfigTests(unittest.TestCase):
    @staticmethod
    def write_config(root: Path, capability: dict) -> None:
        config_dir = root / "src-tauri" / "capabilities"
        config_dir.mkdir(parents=True)
        (root / "src-tauri" / "tauri.conf.json").write_text(
            json.dumps(
                {
                    "bundle": {
                        "createUpdaterArtifacts": False,
                        "resources": {"../build/desktop-resources/": "desktop-resources"},
                    }
                }
            ),
            encoding="utf-8",
        )
        (config_dir / "cap.json").write_text(json.dumps(capability), encoding="utf-8")

    @staticmethod
    def check(root: Path) -> audit.Report:
        report = audit.Report()
        audit.check_config(root, report)
        return report

    def test_the_delivered_floating_ball_window_is_accepted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.write_config(
                root,
                {
                    "identifier": "floating-ball",
                    "windows": ["floating-ball"],
                    "permissions": ["core:window:allow-start-dragging"],
                },
            )
            self.assertEqual(self.check(root).failures, [])

    def test_the_delivered_speech_bar_window_is_accepted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.write_config(
                root,
                {
                    "identifier": "speech-bar",
                    "windows": ["speech-bar"],
                    "permissions": [
                        "core:window:allow-start-dragging",
                        "core:event:allow-listen",
                    ],
                },
            )
            self.assertEqual(self.check(root).failures, [])

    def test_an_unknown_window_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.write_config(
                root,
                {"identifier": "evil", "windows": ["evil-window"], "permissions": ["core:default"]},
            )
            failures = self.check(root).failures
            self.assertTrue(
                any("targets unexpected window evil-window" in failure for failure in failures),
                failures,
            )

    def test_the_checked_in_capabilities_pass(self) -> None:
        # A new capability file is what broke the T33 package gate; this runs
        # the allowlist over the real ``src-tauri/capabilities`` directory.
        self.assertEqual(self.check(ROOT).failures, [])


class ContractDeadlineTests(unittest.TestCase):
    def test_the_audit_pins_the_design_deadlines(self) -> None:
        # ``docs/design/20-desktop-integration.md`` §1 gives the control thread
        # 3s after stdin EOF; the app's own shutdown also asks for 3s.
        self.assertEqual(audit.EOF_EXIT_DEADLINE, 3.0)
        self.assertEqual(audit.SHUTDOWN_DEADLINE, 3.0)
        self.assertEqual(audit.EOF_EXIT_OBSERVATION, 5.0)
        self.assertEqual(audit.SHUTDOWN_OBSERVATION, 5.0)


class FindPackageTests(unittest.TestCase):
    def test_windows_selects_the_installer_for_the_version(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            nsis = root / "target" / "release" / "bundle" / "nsis"
            nsis.mkdir(parents=True)
            wanted = nsis / "Transly_0.1.0_x64-setup.exe"
            wanted.write_bytes(b"x")
            (nsis / "Transly_0.0.9_x64-setup.exe").write_bytes(b"x")
            self.assertEqual(packager.find_package(root, "windows", "0.1.0"), wanted)

    def test_windows_without_an_installer_is_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(build.BuildError):
                packager.find_package(Path(directory), "windows", "0.1.0")

    def test_macos_without_an_app_bundle_is_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(build.BuildError):
                packager.find_package(Path(directory), "darwin", "0.1.0")


class MachOTests(unittest.TestCase):
    def test_builder_and_auditor_use_the_same_parser(self) -> None:
        self.assertIs(build.is_macho, transly_macho.is_macho)
        self.assertIs(audit.is_macho, transly_macho.is_macho)
        self.assertIs(build.mach_o_minimum_os, audit.macho_minimum_os)
        self.assertIn(b"\xce\xfa\xed\xfe", transly_macho.MACHO_MAGICS)

    @unittest.skipUnless(sys.platform == "darwin", "Mach-O only")
    def test_both_scripts_read_the_same_host_binary(self) -> None:
        path = Path("/usr/bin/true")
        self.assertIsNotNone(audit.macho_minimum_os(path))
        self.assertEqual(build.mach_o_minimum_os(path), audit.macho_minimum_os(path))


class AuditPdfTests(unittest.TestCase):
    def test_reopens_both_fixture_exports_without_warnings(self) -> None:
        from transly_engine.pdf import run_render_pages
        from transly_engine.pdf.fixtures import write_ocr_fixture

        for filename, block in (("born-digital.pdf", "line"), ("scanned.pdf", "ocr")):
            with self.subTest(filename=filename), tempfile.TemporaryDirectory() as directory:
                output = Path(directory)
                result = run_render_pages(
                    ROOT / "engine" / "tests" / "pdf" / "fixtures" / filename,
                    output,
                    ocr_fixture=write_ocr_fixture(output),
                    translations={f"pdf:page:0:{block}:0": "Translated."},
                )
                self.assertEqual(result.warnings, ())
                audit.check_pdf_export(output / "translated.pdf", "Translated.")

    def test_rejects_a_header_or_the_untranslated_source(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            exported = Path(directory) / "translated.pdf"
            exported.write_bytes(b"%PDF-1.7\n")
            with self.assertRaises(audit.AuditError):
                audit.check_pdf_export(exported, "Translated.")
            shutil.copy(ROOT / "engine" / "tests" / "pdf" / "fixtures" / "born-digital.pdf", exported)
            with self.assertRaises(audit.AuditError):
                audit.check_pdf_export(exported, "Translated.")


class AuditHandshakeTests(unittest.TestCase):
    def test_release_audit_rejects_a_missing_engine(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = make_package(Path(directory))
            shutil.rmtree(resources / "sidecar")
            result = subprocess.run(
                [
                    sys.executable, str(ROOT / "scripts" / "audit-package.py"),
                    "--package", str(resources),
                    "--expect-commit", manifest_document()["source_commit"],
                    "--checks", "resources,handshake,exit,clean-install,pdf",
                    "--json",
                ],
                capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            failures = json.loads(result.stdout)["failures"]
            self.assertIn("cannot handshake: engine executable is missing", failures)
            self.assertIn("cannot verify exit: engine executable is missing", failures)

    def test_a_dead_engine_fails_the_handshake(self) -> None:
        if sys.platform == "win32":
            self.skipTest("POSIX shell fixture")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            engine = resources / "sidecar" / "transly-engine" / "transly-engine"
            shutil.copy("/usr/bin/false", engine)
            report = audit.Report()
            audit.check_handshake(resources, report)
            self.assertTrue(report.failures)
            self.assertTrue(any("handshake failed" in failure for failure in report.failures))

    def test_uuid7_has_the_version_and_variant(self) -> None:
        value = audit.uuid7()
        self.assertRegex(
            value,
            r"^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$",
        )


@unittest.skipIf(sys.platform == "win32", "POSIX fixture engine")
class AuditExitTests(unittest.TestCase):
    def setUp(self) -> None:
        self._directory = tempfile.TemporaryDirectory()
        self.root = Path(self._directory.name)
        self.resources = make_resources(self.root)
        self.child_pid_log = self.root / "child.pids"

    def tearDown(self) -> None:
        if self.child_pid_log.is_file():
            for line in self.child_pid_log.read_text(encoding="utf-8").split():
                try:
                    os.kill(int(line), signal.SIGKILL)
                except (ProcessLookupError, PermissionError, ValueError):
                    pass
        self._directory.cleanup()

    def run_exit(self, **fixture) -> audit.Report:
        install_engine(self.resources, child_pid_path=self.child_pid_log, **fixture)
        report = audit.Report()
        with mock.patch.object(audit, "macho_or_pe", return_value=True):
            with mock.patch.object(audit, "EOF_EXIT_DEADLINE", 0.5):
                with mock.patch.object(audit, "EOF_EXIT_OBSERVATION", 3.0):
                    audit.check_exit(self.resources, report)
        return report

    def test_a_bounded_shutdown_and_stdin_eof_pass(self) -> None:
        report = self.run_exit()
        self.assertEqual(report.failures, [])
        self.assertTrue(any("stdin EOF exited" in note for note in report.notes))

    def test_a_slow_eof_exit_fails_the_contract_deadline(self) -> None:
        report = self.run_exit(slow_eof=1.5)
        self.assertTrue(any("above the" in failure for failure in report.failures), report.failures)

    def test_a_child_left_behind_fails_the_exit_check(self) -> None:
        report = self.run_exit(spawn_child=True)
        self.assertTrue(
            any("owned process" in failure for failure in report.failures), report.failures
        )


class CheckExpansionTests(unittest.TestCase):
    def test_all_names_every_release_check(self) -> None:
        expanded = audit.parse_checks("all")
        for name in audit.ALL_CHECKS:
            self.assertIn(name, expanded)
        self.assertEqual(len(expanded), len(audit.ALL_CHECKS))

    def test_smoke_is_the_t04_subset(self) -> None:
        self.assertEqual(audit.parse_checks("smoke"), ["resources", "handshake", "exit"])

    def test_an_unknown_check_is_rejected(self) -> None:
        with self.assertRaises(audit.AuditError):
            audit.parse_checks("resources,not-a-check")


class ReleaseManifestTests(unittest.TestCase):
    def test_the_auditor_accepts_a_release_profile(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root, manifest_document(profile="release"))
            report = AuditResourceTests.check(root)
            self.assertEqual(report.failures, [])


class NoticesSbomTests(unittest.TestCase):
    def test_a_gpl_marker_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            bundle_root = root / "Transly.app"
            (bundle_root / "Contents" / "Resources" / "COPYING.GPL").write_text("gpl", encoding="utf-8")
            report = audit.Report()
            audit.check_notices_sbom(root / "Transly.app", resources, report, None)
            self.assertTrue(any("GPL" in failure for failure in report.failures), report.failures)

    def test_a_ffmpeg_binary_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            bundle_root = root / "Transly.app"
            (bundle_root / "Contents" / "Resources" / "ffmpeg").write_bytes(b"x")
            report = audit.Report()
            audit.check_notices_sbom(root / "Transly.app", resources, report, None)
            self.assertTrue(any("FFmpeg" in failure for failure in report.failures), report.failures)

    def test_a_clean_tree_produces_an_sbom(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            report = audit.Report()
            with mock.patch.object(audit, "verify_bundle_signature"):
                audit.check_notices_sbom(root / "Transly.app", resources, report, None)
            self.assertEqual(report.failures, [])


class FreezeTests(unittest.TestCase):
    def test_freeze_records_variant_under_platform_arch(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            record = audit.build_freeze_record(
                root / "Transly.app",
                root / "Transly.app" / "Contents" / "Resources",
                root,
                artifact=None,
                variant="A",
                evidence_dir=None,
            )
            frozen = audit.freeze_package(
                root / "frozen-packages.json", record, source_commit="0" * 40
            )
            key = f"{record['platform']}-{record['arch']}"
            self.assertEqual(frozen["packages"][key]["status"], "frozen")
            self.assertEqual(frozen["packages"][key]["variants"]["A"]["variant"], "A")
            self.assertEqual(record["install_path"], "/Applications/Transly.app")


class FreezeReasonsTests(unittest.TestCase):
    def test_freeze_gate_refuses_a_partial_check_run(self) -> None:
        record = {"artifact": "artifacts/Transly-A.zip", "artifact_sha256": "a" * 64}
        failures = audit.freeze_gate_failures(["resources"], True, record)
        self.assertTrue(any("full 'all' gate" in failure for failure in failures), failures)
        # A full gate with a real hash is accepted.
        self.assertEqual(audit.freeze_gate_failures(list(audit.ALL_CHECKS), True, record), [])

    def test_freeze_gate_refuses_a_missing_artifact_hash(self) -> None:
        record: dict = {}
        failures = audit.freeze_gate_failures(list(audit.ALL_CHECKS), True, record)
        self.assertTrue(any("--artifact" in failure for failure in failures), failures)

    def test_freezing_clears_stale_reasons(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            resources = root / "Transly.app" / "Contents" / "Resources"
            record = audit.build_freeze_record(
                root / "Transly.app", resources, root,
                artifact=None, variant="A", evidence_dir=None,
            )
            frozen_path = root / "frozen-packages.json"
            key = f"{record['platform']}-{record['arch']}"
            frozen_path.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "packages": {
                            key: {
                                "status": "not-verified",
                                "reasons": ["no host: stale"],
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            frozen = audit.freeze_package(frozen_path, record, source_commit="0" * 40)
            entry = frozen["packages"][key]
            self.assertEqual(entry["status"], "frozen")
            self.assertNotIn("reasons", entry)
            self.assertNotIn("not_verified_reasons", entry)


class LicenseBindingTests(unittest.TestCase):
    def test_deleting_the_llama_license_fails_the_sbom(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            runtime = resources / "runtime" / "llama" / "metal"
            # A provenance note and an AUTHORS list remain, so a generic name
            # match would still pass; the exact LICENSE binding must not.
            (runtime / "NOTICES.txt").write_text("provenance", encoding="utf-8")
            (runtime / "AUTHORS").write_text("authors", encoding="utf-8")
            (runtime / "LICENSE").unlink()
            report = audit.Report()
            audit.check_notices_sbom(root / "Transly.app", resources, report, None)
            self.assertTrue(
                any("no license notice file bound" in failure for failure in report.failures),
                report.failures,
            )

    def test_the_sbom_lists_no_phantom_font_component(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            sbom = audit.build_sbom(root / "Transly.app", audit.read_manifest(resources))
            names = [component["name"] for component in sbom["components"]]
            self.assertFalse(any("font" in name.lower() for name in names), names)


class SeparationGuardTests(unittest.TestCase):
    def test_equal_roots_are_not_separated(self) -> None:
        self.assertFalse(build.install_data_separated("/Applications/Transly.app", "/Applications/Transly.app"))
        self.assertFalse(build.install_data_separated("/Applications/Transly.app", "/Applications/Transly.app/data"))
        self.assertTrue(build.install_data_separated("/Applications/Transly.app", "~/Library/Application Support/com.transly.app"))

    def test_the_audit_refuses_a_shared_install_and_data_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            report = audit.Report()
            with mock.patch.object(audit, "INSTALL_PATHS", {"darwin": "/Shared/Root", "windows": "%LOCALAPPDATA%\\Root"}):
                with mock.patch.object(audit, "DATA_ROOTS", {"darwin": "/Shared/Root", "windows": "%LOCALAPPDATA%\\Root"}):
                    audit.check_manifest(
                        root / "Transly.app" / "Contents" / "Resources", root, report,
                        expected_commit=build.source_state(ROOT)[0],
                    )
            self.assertTrue(any("not separate" in failure for failure in report.failures), report.failures)


class FrozenManifestValidatorTests(unittest.TestCase):
    def frozen_manifest(self, root: Path, packages: dict) -> Path:
        frozen_path = root / "frozen-packages.json"
        frozen_path.write_text(
            json.dumps({"schema_version": 1, "packages": packages}), encoding="utf-8"
        )
        return frozen_path

    def frozen_variant(self, root: Path, variant: str) -> dict:
        artifact = root / f"Transly-{variant}.zip"
        artifact.write_bytes(f"real {variant} archive bytes".encode())
        return {
            "variant": variant,
            "artifact": artifact.name,
            "artifact_sha256": hashlib.sha256(artifact.read_bytes()).hexdigest(),
        }

    def test_a_hand_edited_hash_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            variants = {variant: self.frozen_variant(root, variant) for variant in ("A", "B")}
            variants["A"]["artifact_sha256"] = "0" * 64
            frozen_path = self.frozen_manifest(
                root, {"darwin-aarch64": {"status": "frozen", "variants": variants}}
            )
            failures = audit.validate_frozen_manifest(frozen_path, root)
            self.assertTrue(any("hashes to" in failure for failure in failures), failures)

    def test_a_frozen_entry_without_variants_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            frozen_path = self.frozen_manifest(root, {"darwin-aarch64": {"status": "frozen"}})
            failures = audit.validate_frozen_manifest(frozen_path, root)
            self.assertTrue(any("no variants object" in failure for failure in failures), failures)

    def test_an_emptied_variants_object_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            frozen_path = self.frozen_manifest(
                root, {"darwin-aarch64": {"status": "frozen", "variants": {}}}
            )
            failures = audit.validate_frozen_manifest(frozen_path, root)
            self.assertTrue(
                any("missing variant(s) A, B" in failure for failure in failures), failures
            )

    def test_a_single_variant_freeze_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            frozen_path = self.frozen_manifest(
                root,
                {
                    "darwin-aarch64": {
                        "status": "frozen",
                        "variants": {"A": self.frozen_variant(root, "A")},
                    }
                },
            )
            failures = audit.validate_frozen_manifest(frozen_path, root)
            self.assertTrue(
                any("missing variant(s) B" in failure for failure in failures), failures
            )

    def test_an_unexpected_variant_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            variants = {variant: self.frozen_variant(root, variant) for variant in ("A", "B")}
            variants["C"] = self.frozen_variant(root, "C")
            frozen_path = self.frozen_manifest(
                root, {"darwin-aarch64": {"status": "frozen", "variants": variants}}
            )
            failures = audit.validate_frozen_manifest(frozen_path, root)
            self.assertTrue(
                any("unexpected variant(s) C" in failure for failure in failures), failures
            )

    def test_a_valid_manifest_validates_clean(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            variants = {variant: self.frozen_variant(root, variant) for variant in ("A", "B")}
            frozen_path = self.frozen_manifest(
                root,
                {
                    "darwin-aarch64": {"status": "frozen", "variants": variants},
                    "windows-x86_64": {
                        "status": "not-verified",
                        "reasons": ["no Windows host"],
                    },
                },
            )
            self.assertEqual(audit.validate_frozen_manifest(frozen_path, root), [])


class OverwriteSurvivalTests(unittest.TestCase):
    def test_markers_survive_an_overwrite(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            app = root / "Transly.app"
            # B is a byte-distinct copy of the same fixture bundle.
            b_root = root / "b"
            b_root.mkdir()
            make_package(b_root)
            report = audit.Report()
            audit.check_overwrite_survival(app, resources, report, b_root / "Transly.app")
            self.assertEqual(report.failures, [])
            self.assertTrue(any("survived the B overwrite" in note for note in report.notes), report.notes)

    def test_missing_b_is_a_failure(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            report = audit.Report()
            audit.check_overwrite_survival(root / "Transly.app", resources, report, None)
            self.assertTrue(any("--overwrite-with" in failure for failure in report.failures), report.failures)


@unittest.skipUnless(sys.platform == "darwin", "ditto is macOS only")
class ZipRoundtripBindingTests(unittest.TestCase):
    def test_a_zip_from_another_build_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            a_resources = root / "Transly.app" / "Contents" / "Resources"
            b_root = root / "b"
            b_root.mkdir()
            b_doc = manifest_document()
            b_doc["build_id"] = f"{b_doc['source_commit'][:12]}-release-20261205T111111Z"
            b_doc["profile"] = "release"
            make_package(b_root, b_doc)
            b_zip = b_root / "Transly-B.zip"
            subprocess.run(
                ["ditto", "-c", "-k", "--keepParent", str(b_root / "Transly.app"), str(b_zip)],
                check=True,
            )
            report = audit.Report()
            with mock.patch.object(audit, "verify_bundle_signature"):
                with mock.patch.object(
                    audit, "designated_requirement",
                    return_value='designated => identifier "com.transly.app"',
                ):
                    audit.check_zip_roundtrip(root / "Transly.app", a_resources, report, b_zip)
            self.assertTrue(
                any("differs" in failure or "restored build" in failure for failure in report.failures),
                report.failures,
            )
            self.assertFalse(
                any("restored the audited bundle" in note for note in report.notes),
                report.notes,
            )


if __name__ == "__main__":
    unittest.main()
