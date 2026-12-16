#!/usr/bin/env python3
"""Dependency gate for the Transly skeleton.

Rules: docs/tech-proposal.md §2 and docs/implementation-frontend.md F01.

Usage: check-dependencies.py [--root REPO] [--self-test]
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

from packaging.requirements import Requirement
from packaging.utils import canonicalize_name
from packaging.version import Version

CORE = "transly-core"
APP = "transly-app"
LAYERS = ("transly-capture", "transly-runtime", "transly-store")
EXPECTED_CRATES = {APP, CORE, *LAYERS}

# The developer scenario runner is not a product crate. It drives the product
# command surface (job creation, pipeline dispatch, portable merge) from outside
# the shipped binary so a scenario exercises the real app assembly instead of a
# copy. Linking the app crate is the point of the tool; `docs/tech-proposal.md`
# §2 records it as a non-shipped workspace member. Only that crate is exempt:
# every other member that links `transly-app` still fails the gate, and nothing
# may depend on the driver itself.
APP_DEPENDENT_TOOLS = {"transly-driver"}

CORE_FORBIDDEN = {
    "tauri",
    "tauri-build",
    "sqlx",
    "diesel",
    "reqwest",
    "ureq",
    "hyper",
    "objc2",
    "core-graphics",
    "core-foundation",
    "cpal",
    "windows",
    "windows-sys",
}

UI_FRAMEWORKS = {
    "react",
    "react-dom",
    "vue",
    "svelte",
    "@angular/core",
    "solid-js",
    "preact",
    "lit",
    "jquery",
    "alpinejs",
}

SOURCE_SUFFIXES = {".ts", ".tsx", ".js", ".jsx", ".mts", ".cts"}

IMPORT_PATTERN = re.compile(
    r"""(?:\bfrom\s+|\bimport\s*\(\s*|\bimport\s+|\brequire\s*\(\s*)["']([^"']+)["']"""
)


def packaged_requirements(engine: Path) -> list[Requirement]:
    project = tomllib.loads((engine / "pyproject.toml").read_text(encoding="utf-8"))["project"]
    extras = project["optional-dependencies"]
    declared = [Requirement(item) for item in project["dependencies"] + extras["pdf"]]
    for extra, names in (
        ("test", {"numpy", "pillow"}),
        ("ocr", {"numpy", "pillow", "onnxruntime"}),
        ("asr", {"sherpa-onnx"}),
    ):
        for item in extras[extra]:
            requirement = Requirement(item)
            if canonicalize_name(requirement.name) in names:
                declared.append(requirement)
    return declared


def check_engine_lock(engine: Path) -> list[str]:
    lock = (engine / "requirements-build.lock").read_text(encoding="utf-8")
    violations = []
    pins = {}
    for line in lock.replace("\\\n", " ").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        spec, *hashes = line.split("--hash=")
        requirement = Requirement(spec.strip())
        name = canonicalize_name(requirement.name)
        if not hashes or not all(re.fullmatch(r"sha256:[0-9a-f]{64}", h.strip()) for h in hashes):
            violations.append(f"requirements-build.lock: {name} needs valid SHA-256 hashes")
        pin = next(iter(requirement.specifier), None)
        if len(requirement.specifier) != 1 or pin.operator != "==" or "*" in pin.version:
            violations.append(f"requirements-build.lock: {name} needs an exact version")
            continue
        if requirement.marker is None:
            pins[name] = Version(pin.version)
    for requirement in packaged_requirements(engine):
        name = canonicalize_name(requirement.name)
        if name not in pins:
            violations.append(f"requirements-build.lock: missing cross-platform pin for {name}")
        elif pins[name] not in requirement.specifier:
            violations.append(f"requirements-build.lock: {name}=={pins[name]} is outside {requirement}")
    return violations


def cargo_direct(workspace_manifest: Path) -> dict:
    """Workspace member -> directly declared dependency package names."""
    command = [
        "cargo",
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        str(workspace_manifest),
    ]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or "cargo metadata failed")
    metadata = json.loads(result.stdout)
    member_ids = set(metadata["workspace_members"])
    return {
        package["name"]: {
            name
            for dependency in package["dependencies"]
            for name in (dependency["name"], dependency.get("rename"))
            if name
        }
        for package in metadata["packages"]
        if package["id"] in member_ids
    }


def parse_lock_graph(lock_text: str) -> dict:
    """Package -> dependency package names, read from Cargo.lock."""
    graph = {}
    name = None
    reading_dependencies = False
    for raw_line in lock_text.splitlines():
        line = raw_line.strip()
        if line == "[[package]]":
            name = None
            reading_dependencies = False
            continue
        if name is None and line.startswith("name = "):
            name = line.split('"')[1]
            graph.setdefault(name, set())
            continue
        if line.startswith("dependencies = ["):
            entry = line[len("dependencies = [") :]
            if entry.endswith("]"):
                entry = entry[:-1]
            else:
                reading_dependencies = True
            if name is not None:
                graph[name].update(_lock_dependency_names(entry))
            continue
        if reading_dependencies:
            if line == "]":
                reading_dependencies = False
                continue
            if name is not None:
                graph[name].update(_lock_dependency_names(line))
    return graph


def _lock_dependency_names(entry: str) -> set:
    names = set()
    for quoted in re.findall(r'"([^"]+)"', entry):
        names.add(quoted.split(" ")[0])
    return names


def lock_closure(graph: dict, roots) -> set:
    reached, pending = set(), list(roots)
    while pending:
        for dependency in graph.get(pending.pop(), ()):
            if dependency not in reached:
                reached.add(dependency)
                pending.append(dependency)
    return reached


def _is_sqlite(package: str) -> bool:
    return "sqlite" in package.lower()


def check_cargo(direct: dict, closure: dict, lock_graph=None) -> list:
    violations = []
    for name in sorted(EXPECTED_CRATES - set(direct)):
        violations.append(f"workspace is missing crate {name}")

    for name, dependencies in sorted(direct.items()):
        if lock_graph is None:
            continue
        for dependency in sorted(dependencies - set(lock_graph)):
            violations.append(f"{name} depends on {dependency}, which Cargo.lock does not resolve")

    core_forbidden = sorted(
        package
        for package in closure.get(CORE, set())
        if package in CORE_FORBIDDEN or package.startswith("tauri-") or _is_sqlite(package)
    )
    for package in core_forbidden:
        violations.append(f"{CORE} must not depend on {package}")

    for package in sorted(closure.get(CORE, set()) & EXPECTED_CRATES - {CORE}):
        violations.append(f"{CORE} must not depend on business crate {package}")

    for name in LAYERS:
        for dependency in sorted(closure.get(name, set()) & (set(LAYERS) - {name})):
            violations.append(f"{name} must not depend on same-layer crate {dependency}")

    for name, dependencies in sorted(direct.items()):
        if name != APP and name not in APP_DEPENDENT_TOOLS and APP in dependencies:
            violations.append(f"{name} must not depend on the app crate {APP}")
    return violations


def cargo_violations(root: Path) -> list:
    direct = cargo_direct(root / "Cargo.toml")
    lock_path = root / "Cargo.lock"
    if not lock_path.is_file():
        return ["Cargo.lock is missing; run a cargo build before the gate"]
    lock_graph = parse_lock_graph(lock_path.read_text(encoding="utf-8"))
    closure = {
        name: lock_closure(lock_graph, dependencies) | set(dependencies)
        for name, dependencies in direct.items()
    }
    return check_cargo(direct, closure, lock_graph)


FIXTURE_FEATURE = 'feature "fixture"'


def fixture_feature_violations(graph: str) -> list:
    """Crates whose `fixture` feature is enabled in a `cargo tree -e features` graph.

    Test and driver doubles live behind a per-crate `fixture` feature (see
    `crates/capture/src/fixture.rs`). The shipped binary must never enable one:
    that is how the app once injected `FakePlatform` and reported success while
    no frame was ever captured.
    """
    violations = []
    for line in graph.splitlines():
        if FIXTURE_FEATURE not in line:
            continue
        owner = line.split(" feature ", 1)[0].strip()
        violations.append(f"{APP} enables the {owner} `fixture` feature: {line.strip()}")
    return violations


def check_fixture_features(root: Path) -> list:
    command = [
        "cargo",
        "tree",
        "-p",
        APP,
        "-e",
        "features",
        "--edges",
        "normal",
        "--prefix",
        "none",
    ]
    result = subprocess.run(command, cwd=root, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or "cargo tree failed")
    return fixture_feature_violations(result.stdout)


def import_specifiers(source: str) -> list:
    return IMPORT_PATTERN.findall(source)


def package_root(specifier: str) -> str:
    parts = specifier.split("/")
    if specifier.startswith("@") and len(parts) > 1:
        return "/".join(parts[:2])
    return parts[0]


def tsconfig_aliases(frontend: Path):
    """Alias patterns declared by the frontend tsconfig, plus escape violations."""
    tsconfig = frontend / "tsconfig.json"
    if not tsconfig.is_file():
        return {}, []
    configuration = json.loads(tsconfig.read_text(encoding="utf-8"))
    options = configuration.get("compilerOptions", {})
    violations = []
    base_url = options.get("baseUrl", ".")
    alias_root = (frontend / base_url).resolve()
    try:
        alias_root.relative_to(frontend.resolve())
    except ValueError:
        violations.append(f"tsconfig baseUrl {base_url} escapes frontend/")
    aliases = {}
    for alias, targets in options.get("paths", {}).items():
        resolved_targets = []
        for target in targets:
            resolved = (alias_root / target).resolve()
            try:
                resolved.relative_to(frontend.resolve())
            except ValueError:
                violations.append(f"path alias {alias} -> {target} escapes frontend/")
            resolved_targets.append(resolved)
        aliases[alias] = resolved_targets
    return aliases, violations


def resolve_specifier(importer: Path, specifier: str, aliases: dict):
    """Absolute target for a relative or aliased specifier, else None."""
    if specifier.startswith("."):
        return (importer.parent / specifier).resolve()
    for alias, targets in aliases.items():
        if alias.endswith("/*"):
            prefix = alias[:-1]
            if specifier.startswith(prefix):
                return (targets[0].parent / specifier[len(prefix) :]).resolve()
        elif specifier == alias:
            return targets[0]
    return None


def iter_sources(directory: Path):
    if not directory.is_dir():
        return
    for source in sorted(directory.rglob("*")):
        if source.suffix in SOURCE_SUFFIXES and source.is_file():
            yield source


def check_ui_framework_imports(frontend: Path) -> list:
    violations = []
    for source in iter_sources(frontend / "src"):
        for specifier in import_specifiers(source.read_text(encoding="utf-8")):
            root = package_root(specifier)
            if root in UI_FRAMEWORKS:
                violations.append(f"{source.relative_to(frontend)} imports UI framework {root}")
                break
    return violations


def check_feature_imports(frontend: Path, aliases: dict) -> list:
    features_dir = frontend / "src" / "features"
    if not features_dir.is_dir():
        return []
    root = frontend.resolve()
    violations = []
    for feature in sorted(path for path in features_dir.iterdir() if path.is_dir()):
        for source in iter_sources(feature):
            for specifier in import_specifiers(source.read_text(encoding="utf-8")):
                target = resolve_specifier(source, specifier, aliases)
                if target is None:
                    continue
                try:
                    parts = target.relative_to(root).parts
                except ValueError:
                    violations.append(
                        f"{source.relative_to(frontend)} imports outside frontend: {specifier}"
                    )
                    break
                if parts[:2] == ("src", "features") and len(parts) > 2 and parts[2] != feature.name:
                    violations.append(
                        f"{source.relative_to(frontend)} imports another feature "
                        f"({parts[2]}) via {specifier}"
                    )
                    break
    return violations


TAURI_INVOKE_OWNER = "src/ipc/tauri-invoke.ts"


def check_tauri_invoke_imports(frontend: Path) -> list:
    """Only the typed wrapper may import Tauri's `invoke`.

    `@tauri-apps/api/core` types the command as `string`, so a raw literal that
    no `command_specs` entry defines compiles and answers `command.unknown` at
    runtime (issue #145: `update_install`). `tauri-invoke.ts` narrows the
    parameter to the generated union; a surface importing `invoke` directly
    reopens the hole.
    """
    violations = []
    for source in iter_sources(frontend / "src"):
        relative = source.relative_to(frontend).as_posix()
        if relative == TAURI_INVOKE_OWNER:
            continue
        for specifier in import_specifiers(source.read_text(encoding="utf-8")):
            if specifier == "@tauri-apps/api/core":
                violations.append(
                    f"{source.relative_to(frontend)} imports @tauri-apps/api/core; "
                    f"use invokeCommand from {TAURI_INVOKE_OWNER}"
                )
                break
    return violations


def check_ui_frameworks(frontend: Path) -> list:
    package_json = frontend / "package.json"
    if not package_json.is_file():
        return [f"missing {package_json}"]
    manifest = json.loads(package_json.read_text(encoding="utf-8"))
    violations = []
    for section in (
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ):
        for dependency, requested in sorted(manifest.get(section, {}).items()):
            candidates = [dependency]
            if isinstance(requested, str) and requested.startswith("npm:"):
                candidates.append(requested[4:].rsplit("@", 1)[0])
            for candidate in candidates:
                if candidate in UI_FRAMEWORKS:
                    violations.append(
                        f"frontend must not use a UI framework: {candidate} "
                        f"({dependency} in {section})"
                    )
                    break
    return violations


def check_frontend(frontend: Path) -> list:
    aliases, alias_violations = tsconfig_aliases(frontend)
    return (
        check_ui_frameworks(frontend)
        + check_ui_framework_imports(frontend)
        + check_feature_imports(frontend, aliases)
        + check_tauri_invoke_imports(frontend)
        + alias_violations
    )


def _expect(failures: list, name: str, violations: list, expected=None) -> None:
    if expected is None:
        passed = violations == []
        detail = "" if passed else f": {violations}"
    else:
        passed = any(expected in violation for violation in violations)
        detail = "" if passed else f": expected {expected!r}, got {violations}"
    print(f"{'ok  ' if passed else 'FAIL'} {name}{detail}")
    if not passed:
        failures.append(name)


def _meta(direct=None, closure=None):
    members = {
        CORE: set(),
        "transly-capture": {CORE},
        "transly-runtime": {CORE},
        "transly-store": {CORE},
        APP: {CORE, "transly-capture", "transly-runtime", "transly-store"},
    }
    members.update(direct or {})
    total = {name: set(dependencies) for name, dependencies in members.items()}
    for name, extra in (closure or {}).items():
        total[name] |= extra
    return members, total


LOCK_FIXTURE = """version = 4

[[package]]
name = "transly-app"
version = "0.1.0"
dependencies = [
 "transly-core",
]

[[package]]
name = "transly-core"
version = "0.1.0"
dependencies = [
 "db-wrapper",
]

[[package]]
name = "db-wrapper"
version = "0.1.0"
dependencies = [
 "rusqlite",
]

[[package]]
name = "rusqlite"
version = "0.32.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""


def _write_crate(workspace: Path, name: str, dependencies=()) -> None:
    crate = workspace / name
    (crate / "src").mkdir(parents=True, exist_ok=True)
    (crate / "src" / "lib.rs").write_text("", encoding="utf-8")
    lines = [
        "[package]",
        f'name = "{name}"',
        'version = "0.1.0"',
        'edition = "2021"',
        "",
        "[dependencies]",
    ]
    for dependency, value in dependencies:
        lines.append(f"{dependency} = {value}")
    (crate / "Cargo.toml").write_text("\n".join(lines) + "\n", encoding="utf-8")


def self_test() -> int:
    failures = []

    direct, closure = _meta()
    _expect(failures, "valid skeleton passes", check_cargo(direct, closure))

    direct, closure = _meta({"transly-runtime": {APP}})
    _expect(
        failures,
        "product crate depending on the app crate is rejected",
        check_cargo(direct, closure),
        f"transly-runtime must not depend on the app crate {APP}",
    )

    direct, closure = _meta({"transly-driver": {APP, CORE, "transly-capture"}})
    _expect(
        failures,
        "developer driver may depend on the app crate",
        check_cargo(direct, closure),
    )

    direct, closure = _meta({"another-tool": {APP}})
    _expect(
        failures,
        "another unlisted tool depending on the app crate is rejected",
        check_cargo(direct, closure),
        f"another-tool must not depend on the app crate {APP}",
    )

    direct, closure = _meta({CORE: {"tauri"}})
    _expect(
        failures,
        "core depending on Tauri is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on tauri",
    )

    direct, closure = _meta({CORE: {"database"}}, {CORE: {"rusqlite"}})
    _expect(
        failures,
        "renamed SQLite dependency is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on rusqlite",
    )

    direct, closure = _meta({CORE: {"db-wrapper"}}, {CORE: {"db-wrapper", "rusqlite"}})
    _expect(
        failures,
        "transitive SQLite dependency is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on rusqlite",
    )

    direct, closure = _meta({CORE: {"ui-kit"}}, {CORE: {"ui-kit", "tauri"}})
    _expect(
        failures,
        "transitive Tauri dependency is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on tauri",
    )

    direct, closure = _meta({"transly-runtime": {"transly-store"}})
    _expect(
        failures,
        "runtime depending on store is rejected",
        check_cargo(direct, closure),
        "transly-runtime must not depend on same-layer crate transly-store",
    )

    direct, closure = _meta({"transly-runtime": {"wrapper"}}, {"transly-runtime": {"wrapper", "transly-store"}})
    _expect(
        failures,
        "transitive same-layer dependency is rejected",
        check_cargo(direct, closure),
        "transly-runtime must not depend on same-layer crate transly-store",
    )

    direct, closure = _meta({CORE: {"tauri-plugin-shell"}})
    _expect(
        failures,
        "Tauri plugin dependency is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on tauri-plugin-shell",
    )

    direct, closure = _meta({CORE: {"windows-sys"}})
    _expect(
        failures,
        "core depending on native Windows API is rejected",
        check_cargo(direct, closure),
        f"{CORE} must not depend on windows-sys",
    )

    direct, closure = _meta({"transly-core": set()})
    _expect(
        failures,
        "missing crate is rejected",
        check_cargo({k: v for k, v in direct.items() if k != "transly-store"}, closure),
        "workspace is missing crate transly-store",
    )

    lock_graph = parse_lock_graph(LOCK_FIXTURE)
    _expect(
        failures,
        "lock graph is parsed recursively",
        [] if lock_closure(lock_graph, {"db-wrapper"}) == {"rusqlite"} else ["unexpected closure"],
    )

    direct, closure = _meta({CORE: {"db-wrapper"}}, {CORE: lock_closure(lock_graph, {"db-wrapper"})})
    _expect(
        failures,
        "lock closure finds SQLite behind a wrapper",
        check_cargo(direct, closure, lock_graph),
        f"{CORE} must not depend on rusqlite",
    )

    _expect(
        failures,
        "shipped app enabling a crate fixture feature is rejected",
        fixture_feature_violations(
            'transly-app v0.1.0 (/repo/src-tauri)\n'
            'transly-capture feature "fixture"\n'
            "transly-capture v0.1.0 (/repo/crates/capture)\n"
        ),
        f"{APP} enables the transly-capture `fixture` feature",
    )
    _expect(
        failures,
        "shipped app without fixture features passes",
        fixture_feature_violations(
            'transly-app v0.1.0 (/repo/src-tauri)\n'
            "transly-capture v0.1.0 (/repo/crates/capture)\n"
        ),
    )

    with tempfile.TemporaryDirectory() as temporary:
        workspace = Path(temporary)
        (workspace / "Cargo.toml").write_text(
            '[workspace]\nresolver = "2"\nmembers = ["stub", "renamed"]\n', encoding="utf-8"
        )
        _write_crate(workspace, "stub")
        _write_crate(
            workspace,
            "renamed",
            [("database", '{ package = "stub", path = "../stub" }')],
        )
        extracted = cargo_direct(workspace / "Cargo.toml")
        _expect(
            failures,
            "cargo metadata reports the real package name behind a rename",
            [] if "stub" in extracted["renamed"] else [str(extracted)],
        )

    with tempfile.TemporaryDirectory() as temporary:
        frontend = Path(temporary) / "frontend"
        (frontend / "src").mkdir(parents=True)
        (frontend / "package.json").write_text("{}", encoding="utf-8")

        (frontend / "package.json").write_text(
            json.dumps({"devDependencies": {"react": "^19.0.0"}}), encoding="utf-8"
        )
        _expect(
            failures,
            "UI framework dependency is rejected",
            check_frontend(frontend),
            "frontend must not use a UI framework: react",
        )

        (frontend / "package.json").write_text(
            json.dumps(
                {
                    "dependencies": {"ui": "npm:react@19.0.0"},
                    "optionalDependencies": {"vue": "3.5.0"},
                }
            ),
            encoding="utf-8",
        )
        _expect(
            failures,
            "npm alias and optional UI framework are rejected",
            check_frontend(frontend),
            "frontend must not use a UI framework: react (ui in dependencies)",
        )

        (frontend / "package.json").write_text("{}", encoding="utf-8")
        (frontend / "src" / "main.ts").write_text('import "react";\n', encoding="utf-8")
        _expect(
            failures,
            "bare UI framework import is rejected",
            check_frontend(frontend),
            "imports UI framework react",
        )
        (frontend / "src" / "main.ts").write_text("", encoding="utf-8")

        (frontend / "src" / "ipc").mkdir(parents=True, exist_ok=True)
        (frontend / "src" / "ipc" / "surface.ts").write_text(
            'import { invoke } from "@tauri-apps/api/core";\n', encoding="utf-8"
        )
        _expect(
            failures,
            "a surface importing Tauri invoke directly is rejected",
            check_frontend(frontend),
            "use invokeCommand from src/ipc/tauri-invoke.ts",
        )
        (frontend / "src" / "ipc" / "surface.ts").unlink()
        (frontend / "src" / "ipc" / "tauri-invoke.ts").write_text(
            'import { invoke } from "@tauri-apps/api/core";\n', encoding="utf-8"
        )
        _expect(
            failures,
            "the typed invoke wrapper is the one allowed importer",
            check_frontend(frontend),
        )
        (frontend / "src" / "ipc" / "tauri-invoke.ts").unlink()

        for feature in ("a", "b"):
            (frontend / "src" / "features" / feature).mkdir(parents=True)
        (frontend / "src" / "features" / "b" / "index.ts").write_text("export const b = 1;\n")
        (frontend / "src" / "features" / "a" / "main.ts").write_text(
            'import { b } from "../b/index";\n', encoding="utf-8"
        )
        _expect(
            failures,
            "feature importing another feature is rejected",
            check_frontend(frontend),
            "imports another feature (b)",
        )

        (frontend / "src" / "features" / "a" / "main.ts").write_text(
            'import { b } from "@b/index";\n', encoding="utf-8"
        )
        (frontend / "tsconfig.json").write_text(
            json.dumps({"compilerOptions": {"paths": {"@b/*": ["src/features/b/*"]}}}),
            encoding="utf-8",
        )
        _expect(
            failures,
            "feature importing another feature through an alias is rejected",
            check_frontend(frontend),
            "imports another feature (b) via @b/index",
        )

        (frontend / "tsconfig.json").write_text(
            json.dumps(
                {"compilerOptions": {"baseUrl": "../", "paths": {"@outside": ["src-tauri/*"]}}}
            ),
            encoding="utf-8",
        )
        _expect(
            failures,
            "path alias escaping frontend is rejected",
            check_frontend(frontend),
            "escapes frontend/",
        )

        (frontend / "tsconfig.json").unlink()
        (frontend / "src" / "features" / "a" / "helper.ts").write_text("export const a = 1;\n")
        (frontend / "src" / "features" / "a" / "main.ts").write_text(
            'import { a } from "./helper";\n', encoding="utf-8"
        )
        _expect(failures, "feature importing its own file is allowed", check_frontend(frontend))

    print(f"\n{len(failures)} failure(s)" if failures else "\nall dependency cases passed")
    return 1 if failures else 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Check Transly module dependencies")
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--self-test", action="store_true", help="run planted violation cases")
    arguments = parser.parse_args(argv)

    if arguments.self_test:
        return self_test()

    root = Path(arguments.root).resolve()
    try:
        violations = (
            cargo_violations(root)
            + check_frontend(root / "frontend")
            + check_fixture_features(root)
            + check_engine_lock(root / "engine")
        )
    except (OSError, RuntimeError, KeyError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    for violation in violations:
        print(f"VIOLATION {violation}")
    if violations:
        return 1
    print("ok: cargo graph, frontend rules and engine build lock")
    return 0


if __name__ == "__main__":
    sys.exit(main())
