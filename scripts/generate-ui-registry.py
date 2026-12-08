#!/usr/bin/env python3
"""Generate the WebView command surface from `command_specs` and the Tauri bridge.

Discovery is static: `src-tauri/src/command_specs/*.json` lists every command,
`frontend/src/features/*/mount.json` lists every feature, and
`src-tauri/src/lib.rs` `generate_handler!` says which commands are their own
Tauri command. A command is accepted only when its name is unique, its surface is
one of the closed set, and its implementation symbol exists in the named Rust
module (textual symbol check; the compiler is the second gate). No user path or
plugin directory is read.

Two artifacts come out of the same table, so the routing cannot drift apart:

* `src-tauri/src/ui_registry_generated.rs` — name and surface for the dispatcher.
* `frontend/src/ipc/command-routes.generated.ts` — every registered name plus the
  subset that is invoked directly instead of through `ui_invoke`.

A command in `generate_handler!` with no spec, or a spec whose command is
dispatched by no module, is an error here. That is how `update_install` used to
answer `command.unknown` from the WebView: it was registered in Rust but missing
from the hand-maintained front-end routing list, and nothing failed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPECS = ROOT / "src-tauri" / "src" / "command_specs"
OUT = ROOT / "src-tauri" / "src" / "ui_registry_generated.rs"
ROUTES_OUT = ROOT / "frontend" / "src" / "ipc" / "command-routes.generated.ts"
MOUNTS = ROOT / "frontend" / "src" / "features"
LIB = ROOT / "src-tauri" / "src" / "lib.rs"
DISPATCH = ROOT / "src-tauri" / "src" / "commands" / "mod.rs"
SURFACES = {"host", "preferences", "speech"}
NAME = re.compile(r"^[a-z][a-z0-9_]{1,63}$")
# The transport bridge (`ui_invoke`, `ui_commands`, ...) is not a product command.
BRIDGE_PREFIX = "ui_dispatch::"


class GenerationError(RuntimeError):
    pass


def handler_paths() -> list[str]:
    """`generate_handler![ui_dispatch::ui_invoke, ...]` entries, in file order."""
    source = LIB.read_text()
    start = source.find("generate_handler![")
    if start < 0:
        raise GenerationError(f"{LIB} has no generate_handler! block")
    end = source.find("])", start)
    if end < 0:
        raise GenerationError(f"{LIB}: unterminated generate_handler! block")
    block = source[start + len("generate_handler![") : end]
    return [entry.strip() for entry in block.split(",") if entry.strip()]


def module_source(path: str) -> Path:
    parts = path.split("::")
    if len(parts) < 3 or parts[0] != "transly_app":
        raise GenerationError(f"implementation must start with transly_app::: {path}")
    module = parts[1:-1]
    function = parts[-1]
    file = ROOT / "src-tauri" / "src" / Path(*module).with_suffix(".rs")
    if not file.is_file():
        raise GenerationError(f"implementation module not found: {file}")
    source = file.read_text()
    if not re.search(rf"\bfn\s+{re.escape(function)}\b", source):
        raise GenerationError(f"implementation fn {function} not found in {file}")
    return file


def router_rules() -> tuple[list[tuple[set[str], set[str], set[str]]], set[str]]:
    """`commands::invoke` as ordered guards: (names, prefixes, modules) + fallback.

    Read from the source instead of restating it here, so the routing table has
    one owner. A command that the router sends to a module other than the one
    its spec names answers `command.unknown` from the WebView, which is how
    `list_history_items` was registered but unreachable.
    """
    source = DISPATCH.read_text()
    marker = "pub(crate) fn invoke("
    index = source.find(marker)
    if index < 0:
        raise GenerationError(f"{DISPATCH.relative_to(ROOT)} has no `pub(crate) fn invoke` router")
    text = source[index + len(marker) :]
    opening = text.find("{")
    if opening < 0:
        raise GenerationError(f"{DISPATCH.relative_to(ROOT)}: malformed invoke signature")
    text = text[opening + 1 :]
    rules: list[tuple[set[str], set[str], set[str]]] = []
    fallback: set[str] = set()
    position = 0
    while position < len(text):
        while position < len(text) and text[position].isspace():
            position += 1
        if not text.startswith("if ", position):
            for match in re.finditer(r"(?:crate::)?([a-z_]+)::invoke\s*\(", text[position:]):
                fallback.add(match.group(1))
            break
        brace = text.find("{", position)
        if brace < 0:
            raise GenerationError(f"{DISPATCH.relative_to(ROOT)}: unterminated if guard")
        condition = text[position:brace]
        depth = 1
        cursor = brace + 1
        while cursor < len(text) and depth:
            if text[cursor] == "{":
                depth += 1
            elif text[cursor] == "}":
                depth -= 1
            cursor += 1
        block = text[brace + 1 : cursor - 1]
        names = set(re.findall(r'command\s*==\s*"([a-z0-9_]+)"', condition))
        for matches in re.finditer(r"matches!\(\s*command\s*,(.*?)\)", condition, re.S):
            names |= set(re.findall(r'"([a-z0-9_]+)"', matches.group(1)))
        prefixes = set(re.findall(r'command\.starts_with\("([a-z0-9_]+)"\)', condition))
        modules = set(re.findall(r"(?:crate::)?([a-z_]+)::invoke\s*\(", block))
        if not names and not prefixes:
            raise GenerationError(
                f"{DISPATCH.relative_to(ROOT)}: a guard routes no command pattern: {condition.strip()[:80]}"
            )
        rules.append((names, prefixes, modules))
        position = cursor
    if not rules:
        raise GenerationError(f"{DISPATCH.relative_to(ROOT)}: no routing guards found")
    return rules, fallback


def routed_modules(
    name: str,
    rules: list[tuple[set[str], set[str], set[str]]],
    fallback: set[str],
) -> set[str]:
    """Modules `commands::invoke` can send `name` to, in source order."""
    for names, prefixes, modules in rules:
        if name in names or any(name.startswith(prefix) for prefix in prefixes):
            return modules
    return fallback


def load_commands() -> list[tuple[str, str, str]]:
    """(name, surface, route) per command, sorted by name."""
    handlers = handler_paths()
    rules, fallback = router_rules()
    seen: dict[str, str] = {}
    commands: list[tuple[str, str, str]] = []
    for spec_file in sorted(SPECS.glob("*.json")):
        try:
            spec = json.loads(spec_file.read_text())
        except json.JSONDecodeError as error:
            raise GenerationError(f"{spec_file.name}: invalid json: {error}") from error
        if spec.get("schema_version") != 1:
            raise GenerationError(f"{spec_file.name}: schema_version must be 1")
        surface = spec.get("surface")
        if surface not in SURFACES:
            raise GenerationError(f"{spec_file.name}: unknown surface {surface!r}")
        entries = spec.get("commands")
        if not isinstance(entries, list) or not entries:
            raise GenerationError(f"{spec_file.name}: commands must be a non-empty list")
        for entry in entries:
            name = entry.get("name")
            if not isinstance(name, str) or not NAME.match(name):
                raise GenerationError(f"{spec_file.name}: invalid command name {name!r}")
            if name in seen:
                raise GenerationError(f"{name}: duplicate command in {seen[name]} and {spec_file.name}")
            seen[name] = spec_file.name
            implementation = entry.get("implementation")
            if not isinstance(implementation, str):
                raise GenerationError(f"{spec_file.name}: {name} has no implementation")
            source = module_source(implementation)
            handler = "::".join(implementation.split("::")[1:])
            if handler in handlers:
                commands.append((name, surface, "direct"))
                continue
            # A dispatched command must have an arm in its module and must be
            # sent to that same module by the surface router. Registration
            # without a reachable arm is how the WebView sees `command.unknown`
            # for a command that "exists".
            if name not in source.read_text():
                raise GenerationError(
                    f"{spec_file.name}: {name} has no arm in {source.relative_to(ROOT)}"
                )
            module = implementation.split("::")[-2]
            targets = routed_modules(name, rules, fallback)
            if module not in targets:
                raise GenerationError(
                    f"{spec_file.name}: {name} is implemented in {module} but "
                    f"{DISPATCH.relative_to(ROOT)} routes it to "
                    f"{', '.join(sorted(targets)) or 'no module'}"
                )
            commands.append((name, surface, "dispatch"))
    if not commands:
        raise GenerationError("no commands were discovered")

    spec_handlers = {
        "::".join(entry["implementation"].split("::")[1:])
        for spec_file in SPECS.glob("*.json")
        for entry in json.loads(spec_file.read_text())["commands"]
    }
    missing = sorted(
        handler
        for handler in handlers
        if not handler.startswith(BRIDGE_PREFIX) and handler not in spec_handlers
    )
    if missing:
        raise GenerationError(
            "generate_handler! registers commands that no command spec lists: "
            + ", ".join(missing)
            + f" (add them to {SPECS.relative_to(ROOT)}/*.json)"
        )
    return sorted(commands)


def load_mounts() -> list[str]:
    mounts: list[str] = []
    if not MOUNTS.is_dir():
        return mounts
    for mount_file in sorted(MOUNTS.glob("*/mount.json")):
        try:
            mount = json.loads(mount_file.read_text())
        except json.JSONDecodeError as error:
            raise GenerationError(f"{mount_file}: invalid json: {error}") from error
        if mount.get("version") != 1:
            raise GenerationError(f"{mount_file}: mount version must be 1")
        feature = mount.get("id")
        if not isinstance(feature, str) or not NAME.match(feature):
            raise GenerationError(f"{mount_file}: invalid feature id {feature!r}")
        if feature in mounts:
            raise GenerationError(f"{mount_file}: duplicate mount {feature}")
        mounts.append(feature)
    return mounts


def render(commands: list[tuple[str, str, str]], mounts: list[str]) -> str:
    lines = [
        "// Generated by scripts/generate-ui-registry.py. Do not edit.",
        "//",
        "// Fixed command names and feature mounts; the dispatcher checks this table",
        "// before it touches the Job host.",
        "",
        "pub(crate) struct CommandSpec {",
        "    pub name: &'static str,",
        "    pub surface: &'static str,",
        "}",
        "",
        "pub(crate) static COMMANDS: &[CommandSpec] = &[",
    ]
    lines.extend(
        f'    CommandSpec {{ name: "{name}", surface: "{surface}" }},'
        for name, surface, _route in commands
    )
    lines.append("];")
    lines.append("")
    lines.append("pub(crate) static MOUNTS: &[&str] = &[")
    lines.extend(f'    "{mount}",' for mount in mounts)
    lines.append("];")
    return "\n".join(lines) + "\n"


def render_routes(commands: list[tuple[str, str, str]]) -> str:
    direct = [name for name, _surface, route in commands if route == "direct"]
    lines = [
        "// Generated by scripts/generate-ui-registry.py. Do not edit.",
        "//",
        "// The WebView -> Rust command surface from `src-tauri/src/command_specs`.",
        "// Every client helper takes a `RegisteredCommand`, so a name that is not in",
        "// this table is a compile error instead of a runtime `command.unknown`.",
        "//",
        "// `DIRECT_COMMANDS` are their own Tauri command and must be invoked directly;",
        "// everything else goes through `ui_invoke` and the Job host dispatcher.",
        "",
        "export const REGISTERED_COMMANDS = [",
    ]
    lines.extend(f'  "{name}",' for name, _surface, _route in commands)
    lines.append("] as const;")
    lines.append("")
    lines.append("export type RegisteredCommand = (typeof REGISTERED_COMMANDS)[number];")
    lines.append("")
    lines.append("export const DIRECT_COMMANDS: ReadonlySet<string> = new Set<RegisteredCommand>([")
    lines.extend(f'  "{name}",' for name in direct)
    lines.append("]);")
    return "\n".join(lines) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    try:
        commands = load_commands()
        mounts = load_mounts()
    except GenerationError as error:
        print(f"ui-registry: {error}", file=sys.stderr)
        return 1
    rendered = render(commands, mounts)
    routes = render_routes(commands)
    if args.check:
        failed = False
        current = OUT.read_text() if OUT.is_file() else ""
        if current != rendered:
            print(f"ui-registry: {OUT} is stale; run scripts/generate-ui-registry.py", file=sys.stderr)
            failed = True
        current_routes = ROUTES_OUT.read_text() if ROUTES_OUT.is_file() else ""
        if current_routes != routes:
            print(
                f"ui-registry: {ROUTES_OUT} is stale; run scripts/generate-ui-registry.py",
                file=sys.stderr,
            )
            failed = True
        if failed:
            return 1
        print(f"ui-registry is current ({len(commands)} commands, {len(mounts)} mounts)")
        return 0
    OUT.write_text(rendered)
    ROUTES_OUT.write_text(routes)
    print(f"wrote {OUT} and {ROUTES_OUT} ({len(commands)} commands, {len(mounts)} mounts)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
