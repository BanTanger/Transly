"""Behavior tests for the packaging and audit scripts.

Run from the repository root:
    python3 -m unittest discover -s packaging/tests -v

No test builds a real package or requires PyInstaller; resource faults use
temporary trees. The handshake fault uses a bundled-looking executable that
exits immediately, proving the audit reports a dead engine instead of passing.
"""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))

import package_build as build  # noqa: E402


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


def host_names() -> tuple[str, str]:
    platform = "darwin" if sys.platform == "darwin" else "windows"
    machine = os.uname().machine if hasattr(os, "uname") else os.environ.get("PROCESSOR_ARCHITECTURE", "")
    arch = "aarch64" if machine in {"arm64", "aarch64"} else "x86_64"
    return platform, arch


def manifest_document(**overrides) -> dict:
    platform, arch = host_names()
    document = {
        "product": "Transly",
        "version": "0.1.0",
        "build_id": "2c5e5aa-smoke",
        "profile": "smoke",
        "platform": platform,
        "arch": arch,
        "minimum_os": "13.0" if platform == "darwin" else "10.0.19045",
        "minimum_os_target": "13.0" if platform == "darwin" else "10.0.19045",
        "protocol_version": 1,
        "data_schema_version": 1,
        "readable_schema_min": 1,
        "readable_schema_max": 1,
        "engine_version": "0.1.0",
        "llama_build": "8360 (test)",
        "backend_names": ["metal"],
        "runtime_provenance": {"source": "test"},
    }
    document.update(overrides)
    return document


def make_package(root: Path, document: dict | None = None) -> Path:
    resources = root / "Transly.app" / "Contents" / "Resources"
    engine = resources / "sidecar" / "transly-engine" / "transly-engine"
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
    (internal / "libpython3.12.dylib").write_bytes(b"zip")
    document = document or manifest_document()
    actual_minimum = audit.macho_minimum_os(engine)
    if actual_minimum:
        document["minimum_os"] = actual_minimum
    (resources / "build-manifest.json").write_text(
        json.dumps(document), encoding="utf-8"
    )
    runtime = resources / "runtime" / "llama" / "metal"
    runtime.mkdir(parents=True)
    shutil.copy(native, runtime / ("llama-server.exe" if sys.platform == "win32" else "llama-server"))
    (runtime / "LICENSE").write_text("llama.cpp license", encoding="utf-8")
    return resources


class TargetTests(unittest.TestCase):
    def test_host_and_alias_resolve(self) -> None:
        target, platform, arch = build.resolve_target("host")
        self.assertEqual(target, build.host_target())
        self.assertIn(platform, {"darwin", "windows"})
        self.assertIn(arch, {"aarch64", "x86_64"})

    def test_cross_target_is_rejected(self) -> None:
        with self.assertRaises(build.PrerequisiteError):
            build.resolve_target("x86_64-unknown-linux-gnu")

    def test_release_is_unavailable_even_with_an_environment_token(self) -> None:
        with mock.patch.dict(os.environ, {"TRANSLY_RELEASE_AUTHORIZATION": "external-approval-1234"}):
            with self.assertRaises(build.PrerequisiteError):
                packager.authorize_release("release")


class BuildLockTests(unittest.TestCase):
    def test_lock_pins_every_artifact_with_a_hash(self) -> None:
        text = (ROOT / "engine" / "requirements-build.lock").read_text(encoding="utf-8")
        requirements: list[str] = []
        current = ""
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            if stripped.endswith("\\"):
                current += stripped[:-1].strip() + " "
            else:
                current += stripped
                requirements.append(current)
                current = ""
        if current:
            requirements.append(current)
        self.assertTrue(any(item.startswith("pyinstaller==6.22.3") for item in requirements))
        self.assertTrue(any(item.startswith("jsonschema==4.25.1") for item in requirements))
        for requirement in requirements:
            self.assertIn("==", requirement)
            self.assertIn("--hash=sha256:", requirement)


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

    def test_manifest_records_the_actual_minimum_os(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory)
            document = build.manifest(
                ROOT,
                profile="smoke",
                target_platform="darwin",
                arch="aarch64",
                runtime=self.runtime("26.0", False),
                resources=resources,
            )
            self.assertEqual(document["minimum_os"], "26.0")
            self.assertEqual(document["minimum_os_target"], "13.0")
            self.assertEqual(document["protocol_version"], build.protocol_version(ROOT))
            self.assertFalse(document["runtime_provenance"]["compatible_with_target_floor"])

    def test_release_refuses_an_incompatible_runtime(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(build.BuildError):
                build.manifest(
                    ROOT,
                    profile="release",
                    target_platform="darwin",
                    arch="aarch64",
                    runtime=self.runtime("26.0", False),
                    resources=Path(directory),
                )

    def test_manifest_validation_rejects_absolute_paths(self) -> None:
        document = manifest_document()
        self.assertEqual(
            build.validate_manifest(
                document, platform_name=document["platform"], arch_name=document["arch"]
            ),
            [],
        )
        document["backend_names"] = ["/Users/someone/models"]
        self.assertTrue(
            build.validate_manifest(
                document, platform_name=document["platform"], arch_name=document["arch"]
            )
        )


class AuditResourceTests(unittest.TestCase):
    def check(self, root: Path) -> audit.Report:
        report = audit.Report()
        audit.check_resources(root / "Transly.app", root, report)
        return report

    def test_clean_minimal_layout_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root)
            report = self.check(root)
            self.assertEqual(report.failures, [])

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
            import shutil

            shutil.rmtree(resources / "sidecar" / "transly-engine" / "_internal")
            self.assertTrue(any("_internal" in failure for failure in self.check(root).failures))

    def test_protocol_mismatch_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_package(root, manifest_document(protocol_version=9))
            self.assertTrue(any("protocol_version" in failure for failure in self.check(root).failures))

    def test_missing_runtime_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = make_package(root)
            import shutil

            shutil.rmtree(resources / "runtime")
            self.assertTrue(any("runtime/llama" in failure for failure in self.check(root).failures))


class AuditHandshakeTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
