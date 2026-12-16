#!/usr/bin/env python3
"""Every `message_key` a Rust command can return must have display copy.

The Job layer stores a stable key (`stage.engine_transport`), never display
copy, and the WebView translates it through `frontend/src/app/messages.ts`. A
key with no entry falls back to the raw wire name, so the user reads
`speech_bar.no_session` instead of a sentence. That is how the subtitle bar and
the model manager shipped: the Rust side grew keys, the catalog did not, and
nothing failed.

Usage:
    python3 scripts/check-message-keys.py
    python3 scripts/check-message-keys.py --list   # print the catalog

A key that is deliberately not user-facing goes in `ALLOWED` with the reason,
an expiry date and the approving human. An expired entry fails the gate.
"""

from __future__ import annotations

import argparse
import datetime
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CATALOG = ROOT / "frontend" / "src" / "app" / "messages.ts"
RUST_ROOTS = (ROOT / "crates", ROOT / "src-tauri" / "src")
PREFIXES = ("stage", "pipeline", "error", "errors", "command", "update", "speech_bar", "input_ref", "capture", "quick_result")
KEY = re.compile(r"^(?:" + "|".join(PREFIXES) + r")\.[a-z0-9_.]+$")
# Keys whose suffix is data, not vocabulary: `speech_bar.srt_parse_failed.3`.
PARAMETRIC = re.compile(r"^(speech_bar\.srt_parse_failed)\.\d+$")

# key -> (reason, expiry, approver). Nothing here is displayed to the user, so
# no copy is required; each entry still needs an expiry so it cannot rot.
ALLOWED: dict[str, tuple[str, str, str]] = {}


def strip_comments(source: str) -> str:
    """Blank out `//` and `/* */` comments, keeping string literals intact."""
    out: list[str] = []
    index = 0
    length = len(source)
    in_string = False
    in_block = False
    while index < length:
        char = source[index]
        if in_block:
            if source.startswith("*/", index):
                in_block = False
                index += 2
                continue
            index += 1
            continue
        if in_string:
            out.append(char)
            if char == "\\":
                out.append(source[index + 1] if index + 1 < length else "")
                index += 2
                continue
            if char == '"':
                in_string = False
            index += 1
            continue
        if source.startswith("//", index):
            while index < length and source[index] != "\n":
                index += 1
            continue
        if source.startswith("/*", index):
            in_block = True
            index += 2
            continue
        if char == '"':
            in_string = True
        out.append(char)
        index += 1
    return "".join(out)


def catalog_keys() -> set[str]:
    source = CATALOG.read_text()
    start = source.find("const MESSAGE_TEXT")
    if start < 0:
        raise SystemExit(f"{CATALOG}: no MESSAGE_TEXT catalog")
    end = source.find("\n};", start)
    if end < 0:
        raise SystemExit(f"{CATALOG}: unterminated MESSAGE_TEXT catalog")
    return set(re.findall(r'^\s*"([^"]+)"\s*:', source[start:end], re.M))


def emitted_keys() -> list[tuple[str, Path, int]]:
    found: list[tuple[str, Path, int]] = []
    files: list[Path] = []
    for root in RUST_ROOTS:
        files.extend(sorted(root.rglob("*.rs")))
    for file in files:
        if "tests" in file.parts:
            continue
        # Build binaries are generators, not runtime command code. Their string
        # literals are contract fixture labels, not message keys: the contract
        # generator's `"input_ref.asset"` shares the `input_ref` prefix but is a
        # fixture name, never a value the WebView displays.
        if "bin" in file.parts:
            continue
        source = strip_comments(file.read_text(encoding="utf-8", errors="replace"))
        for line_number, line in enumerate(source.splitlines(), 1):
            for literal in re.findall(r'"([^"\n]*)"', line):
                if KEY.match(literal):
                    found.append((literal, file, line_number))
    return found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Check every emitted message key has copy")
    parser.add_argument("--list", action="store_true", help="print the catalog and exit")
    args = parser.parse_args(argv)

    catalog = catalog_keys()
    if args.list:
        for key in sorted(catalog):
            print(key)
        return 0

    today = datetime.date.today()
    problems: list[str] = []
    for key, (reason, expiry, approver) in sorted(ALLOWED.items()):
        try:
            deadline = datetime.date.fromisoformat(expiry)
        except ValueError:
            problems.append(f"ALLOWED[{key!r}]: expiry {expiry!r} is not an ISO date")
            continue
        if deadline <= today:
            problems.append(
                f"ALLOWED[{key!r}]: expired {expiry} (approved by {approver}); "
                "add the display copy or renew the approval"
            )
        if not reason.strip() or not approver.strip():
            problems.append(f"ALLOWED[{key!r}]: needs a reason and an approver")

    checked: set[str] = set()
    missing: set[str] = set()
    for key, file, line_number in emitted_keys():
        parametric = PARAMETRIC.match(key)
        name = parametric.group(1) if parametric else key
        checked.add(name)
        if name in catalog or name in ALLOWED or name in missing:
            continue
        missing.add(name)
        problems.append(
            f"{file.relative_to(ROOT)}:{line_number}: {name} has no entry in "
            f"{CATALOG.relative_to(ROOT)} (add display copy or an ALLOWED entry)"
        )

    if problems:
        for problem in problems:
            print(f"message-keys: {problem}", file=sys.stderr)
        print(f"message-keys: {len(problems)} problem(s)", file=sys.stderr)
        return 1
    print(f"message-keys: every emitted key has copy ({len(checked)} keys)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
