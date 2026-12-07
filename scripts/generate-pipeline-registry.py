#!/usr/bin/env python3
"""Generate the fixed Stage registry from capability-owned handler files.

Usage:
    python3 scripts/generate-pipeline-registry.py            # write outputs
    python3 scripts/generate-pipeline-registry.py --check    # fail on drift

Discovery is closed: the generator only reads fixed local files

    src-tauri/src/pipeline_handlers/<capability>.rs
    engine/transly_engine/pipelines/registrations/<capability>.py

and writes the two machine-owned module lists. Each handler file declares its
own routes with the actual function pointer (Rust) or function object (Python);
the generator rejects a missing function, an unknown Pipeline/Stage/subtype/output
format, a Stage outside its pipeline, or a duplicate route key.

A user path, a plugin directory and any runtime-supplied module name are never
accepted. The authoritative enum values and stage paths come from
``contracts/schema.json``.
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import sys
from pathlib import Path

DEFAULT_REPO_ROOT = Path(__file__).resolve().parents[1]

RUST_HANDLERS = Path("src-tauri/src/pipeline_handlers")
RUST_OUTPUT = Path("src-tauri/src/pipeline_registry_generated.rs")
PYTHON_HANDLERS = Path("engine/transly_engine/pipelines/registrations")
PYTHON_OUTPUT = Path("engine/transly_engine/pipelines/registry_generated.py")

# Closed input-subtype whitelist. Text is the delivered capture input, cue is
# the subtitle document, page is an image/comic/PDF page, audio is a granted
# media file that runs VAD and ASR, web is a pasted web link and video is the
# video-link input ref; a future capability adds its value here together with
# its own registration.
INPUT_SUBTYPES = frozenset({"text", "cue", "page", "audio", "web", "video"})

_RUST_ROUTE = re.compile(
    r"RouteDescriptor\s*\{\s*"
    r"key\s*:\s*RouteKey::new\(\s*"
    r"(?:[A-Za-z_][A-Za-z0-9_]*::)*Pipeline::(?P<pipeline>[A-Za-z0-9_]+)\s*,\s*"
    r"(?:[A-Za-z_][A-Za-z0-9_]*::)*Stage::(?P<stage>[A-Za-z0-9_]+)\s*,\s*"
    r"(?:[A-Za-z_][A-Za-z0-9_]*::)*InputSubtype::(?P<input_subtype>[A-Za-z0-9_]+)\s*,\s*"
    r"(?:[A-Za-z_][A-Za-z0-9_]*::)*OutputFormat::(?P<output_format>[A-Za-z0-9_]+)\s*,?\s*"
    r"\)\s*,\s*"
    r"handler\s*:\s*(?:[A-Za-z_][A-Za-z0-9_]*::)*StageHandler::(?P<kind>[A-Za-z0-9_]+)\s*"
    r"\(\s*(?P<handler>[A-Za-z_][A-Za-z0-9_]*)\s*\)\s*,?\s*"
    r"\}",
    re.DOTALL,
)

_IDENTIFIER = re.compile(r"^[a-z][a-z0-9_]*$")


class GenerationError(ValueError):
    """A handler file cannot be part of the fixed registry."""


def camel_to_snake(name: str) -> str:
    first = re.sub(r"(.)([A-Z][a-z]+)", r"\1_\2", name)
    return re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", first).lower()


def load_schema(repo_root: Path) -> tuple[set[str], set[str], set[str], dict[str, list[list[str]]]]:
    path = repo_root / "contracts" / "schema.json"
    try:
        schema = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise GenerationError(f"cannot read {path}: {error}") from error
    defs = schema["$defs"]
    pipelines = set(defs["Pipeline"]["enum"])
    stages = set(defs["Stage"]["enum"])
    output_formats = set(defs["OutputFormat"]["enum"])
    stage_paths = schema["x-transly"]["stage_paths"]
    return pipelines, stages, output_formats, stage_paths


def handler_files(directory: Path, suffix: str) -> list[Path]:
    if not directory.is_dir():
        raise GenerationError(f"missing handler directory {directory}")
    files = sorted(
        path
        for path in directory.iterdir()
        if path.is_file() and path.suffix == suffix and path.stem != "__init__"
    )
    for path in files:
        if not _IDENTIFIER.fullmatch(path.stem):
            raise GenerationError(f"invalid handler file name {path.name!r}")
    return files


def parse_rust_file(
    path: Path,
    pipelines: set[str],
    stages: set[str],
    output_formats: set[str],
    stage_paths: dict[str, list[list[str]]],
) -> list[tuple[str, str, str, str]]:
    source = path.read_text(encoding="utf-8")
    # Handler tests build throwaway descriptors to prove rejection, so they are
    # not routes. A file keeps its test module last; everything from the first
    # `#[cfg(test)]` on is test-only code.
    source = re.sub(r"#\[cfg\(test\)\][\s\S]*$", "", source)
    literals = len(re.findall(r"\bRouteDescriptor\s*\{", source))
    routes = []
    for match in _RUST_ROUTE.finditer(source):
        pipeline = camel_to_snake(match.group("pipeline"))
        stage = camel_to_snake(match.group("stage"))
        input_subtype = camel_to_snake(match.group("input_subtype"))
        output_format = camel_to_snake(match.group("output_format"))
        kind = camel_to_snake(match.group("kind"))
        handler = match.group("handler")
        if kind != stage:
            raise GenerationError(
                f"{path.name}: handler {handler!r} is registered as {kind} for stage {stage}"
            )
        if not re.search(rf"\bfn\s+{re.escape(handler)}\s*\(", source):
            raise GenerationError(f"{path.name}: handler {handler!r} is not defined in its file")
        routes.append(
            _validate_key(
                path.name, pipeline, stage, input_subtype, output_format,
                pipelines, stages, output_formats, stage_paths,
            )
        )
    if literals == 0:
        raise GenerationError(f"{path.name}: no RouteDescriptor is declared")
    if literals != len(routes):
        raise GenerationError(
            f"{path.name}: {literals} RouteDescriptor literals but {len(routes)} parsed"
        )
    ensure_unique(path.name, routes)
    return routes


def parse_python_file(
    path: Path,
    pipelines: set[str],
    stages: set[str],
    output_formats: set[str],
    stage_paths: dict[str, list[list[str]]],
) -> list[tuple[str, str, str, str]]:
    try:
        tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    except SyntaxError as error:
        raise GenerationError(f"{path.name}: cannot parse: {error}") from error
    functions = {
        node.name
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
    }
    declared = None
    for node in tree.body:
        targets = []
        if isinstance(node, ast.Assign):
            targets = [target for target in node.targets if isinstance(target, ast.Name)]
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            targets = [node.target]
        if any(target.id == "ROUTES" for target in targets):
            declared = node.value
    if declared is None:
        raise GenerationError(f"{path.name}: no ROUTES assignment")
    if not isinstance(declared, (ast.Tuple, ast.List)):
        raise GenerationError(f"{path.name}: ROUTES must be a tuple or list of Route(...)")
    routes = []
    for element in declared.elts:
        if not isinstance(element, ast.Call) or not isinstance(element.func, ast.Name):
            raise GenerationError(f"{path.name}: ROUTES entries must be Route(...) calls")
        if element.func.id != "Route":
            raise GenerationError(f"{path.name}: unsupported descriptor {element.func.id}")
        if element.args:
            raise GenerationError(f"{path.name}: Route() takes keyword arguments only")
        fields: dict[str, ast.expr] = {}
        for keyword in element.keywords:
            if keyword.arg is None:
                raise GenerationError(f"{path.name}: Route() does not accept **kwargs")
            if keyword.arg in fields:
                raise GenerationError(f"{path.name}: duplicate keyword {keyword.arg!r}")
            fields[keyword.arg] = keyword.value
        expected = {"pipeline", "stage", "input_subtype", "output_format", "handler"}
        if set(fields) != expected:
            missing = sorted(expected - set(fields))
            extra = sorted(set(fields) - expected)
            raise GenerationError(
                f"{path.name}: Route() fields mismatch (missing={missing}, extra={extra})"
            )
        values: dict[str, str] = {}
        for field in ("pipeline", "stage", "input_subtype", "output_format"):
            value = fields[field]
            if not isinstance(value, ast.Constant) or not isinstance(value.value, str):
                raise GenerationError(f"{path.name}: {field} must be a string literal")
            values[field] = value.value
        handler_node = fields["handler"]
        if not isinstance(handler_node, ast.Name):
            raise GenerationError(f"{path.name}: handler must be a defined function name")
        if handler_node.id not in functions:
            raise GenerationError(
                f"{path.name}: handler {handler_node.id!r} is not defined in its module"
            )
        routes.append(
            _validate_key(
                path.name,
                values["pipeline"],
                values["stage"],
                values["input_subtype"],
                values["output_format"],
                pipelines,
                stages,
                output_formats,
                stage_paths,
            )
        )
    if not routes:
        raise GenerationError(f"{path.name}: no routes are declared")
    ensure_unique(path.name, routes)
    return routes


def _validate_key(
    origin: str,
    pipeline: str,
    stage: str,
    input_subtype: str,
    output_format: str,
    pipelines: set[str],
    stages: set[str],
    output_formats: set[str],
    stage_paths: dict[str, list[list[str]]],
) -> tuple[str, str, str, str]:
    if pipeline not in pipelines:
        raise GenerationError(f"{origin}: unknown pipeline {pipeline!r}")
    if stage not in stages:
        raise GenerationError(f"{origin}: unknown stage {stage!r}")
    if input_subtype not in INPUT_SUBTYPES:
        raise GenerationError(f"{origin}: unknown input subtype {input_subtype!r}")
    if output_format not in output_formats:
        raise GenerationError(f"{origin}: unknown output format {output_format!r}")
    if not any(stage in path for path in stage_paths[pipeline]):
        raise GenerationError(
            f"{origin}: stage {stage!r} is not in pipeline {pipeline!r}"
        )
    return (pipeline, stage, input_subtype, output_format)


def ensure_unique(origin: str, routes: list[tuple[str, str, str, str]]) -> None:
    seen: set[tuple[str, str, str, str]] = set()
    for route in routes:
        if route in seen:
            raise GenerationError(f"{origin}: duplicate route {'/'.join(route)}")
        seen.add(route)


def render_rust(modules: list[str]) -> str:
    lines = [
        "//! Generated by scripts/generate-pipeline-registry.py from the fixed",
        "//! handler files under src-tauri/src/pipeline_handlers. Do not edit.",
        "//!",
        "//! Each entry is one capability-owned route table. The dispatcher validates",
        "//! keys, stages and handler kinds again before serving a unit.",
        "",
        "pub(crate) static HANDLER_ROUTES: &[&[crate::pipeline_registry::RouteDescriptor]] = &[",
    ]
    lines.extend(
        f"    crate::pipeline_registry::handlers::{name}::ROUTES," for name in modules
    )
    lines.append("];")
    return "\n".join(lines) + "\n"


def render_python(modules: list[str]) -> str:
    lines = [
        '"""Generated by scripts/generate-pipeline-registry.py from the fixed',
        "registration modules under engine/transly_engine/pipelines/registrations.",
        'Do not edit."""',
        "",
        "from __future__ import annotations",
        "",
    ]
    if modules:
        lines.extend(
            f"from transly_engine.pipelines.registrations import {name} as _{name}"
            for name in modules
        )
        lines.append("")
        items = ", ".join(f"_{name}" for name in modules)
        lines.append(f"REGISTRATIONS = ({items},)")
    else:
        lines.append("REGISTRATIONS = ()")
    return "\n".join(lines) + "\n"


def render(repo_root: Path) -> dict[Path, str]:
    pipelines, stages, output_formats, stage_paths = load_schema(repo_root)

    rust_modules = []
    for path in handler_files(repo_root / RUST_HANDLERS, ".rs"):
        parse_rust_file(path, pipelines, stages, output_formats, stage_paths)
        rust_modules.append(path.stem)

    python_modules = []
    for path in handler_files(repo_root / PYTHON_HANDLERS, ".py"):
        parse_python_file(path, pipelines, stages, output_formats, stage_paths)
        python_modules.append(path.stem)

    return {
        repo_root / RUST_OUTPUT: render_rust(rust_modules),
        repo_root / PYTHON_OUTPUT: render_python(python_modules),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=DEFAULT_REPO_ROOT)
    parser.add_argument("--check", action="store_true", help="report drift instead of writing")
    args = parser.parse_args(argv)
    repo_root = args.repo_root.resolve()

    try:
        outputs = render(repo_root)
    except GenerationError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    if args.check:
        problems = []
        for path, content in outputs.items():
            if not path.exists():
                problems.append(f"missing generated file {path}")
            elif path.read_text(encoding="utf-8") != content:
                problems.append(f"stale generated file {path}")
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        if problems:
            print(
                "error: pipeline registry is stale; rerun "
                "python3 scripts/generate-pipeline-registry.py",
                file=sys.stderr,
            )
            return 1
        print(f"pipeline registry is current ({len(outputs)} files)")
        return 0

    for path, content in outputs.items():
        if path.exists() and path.read_text(encoding="utf-8") == content:
            print(f"unchanged {path.relative_to(repo_root)}")
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        print(f"wrote {path.relative_to(repo_root)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
