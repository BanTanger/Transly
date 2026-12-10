#!/usr/bin/env python3
"""Stage only the llama.cpp files the product spawns into the release tree.

A released llama.cpp archive carries every tool its project builds. Transly
spawns one of them, ``llama-server``, so the rest (``llama-cli``,
``llama-quantize``, ``llama-bench``, ``llama-tts``, ...) is weight a user pays
for on every update: ~30 MB compressed on macOS and ~75 MB raw on Windows. The
staged tree is therefore an allowlist, and ``--max-bytes`` turns "someone
copied the distribution again" into a failed build instead of a slower
download.

Nothing outside the allowlist is a product surface: the desktop app only ever
spawns ``llama-server`` (see ``crates/runtime/src/llm/local/launch.rs``), and
the engine sidecar runs its own ONNX runtime rather than a llama.cpp tool.

Usage:
    python3 scripts/stage-llama-runtime.py \
        --source "$RUNNER_TEMP/llama-b8360" \
        --destination staging/llama/metal \
        --max-bytes 33554432
    python3 scripts/stage-llama-runtime.py --self-test
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile
from pathlib import Path

# The one executable the product runs. Both platforms are listed so a staging
# tree produced on either host is filtered by the same rule.
EXECUTABLES = ("llama-server", "llama-server.exe")
# Licence notices the package auditor requires every backend to carry.
NOTICES = ("LICENSE", "LICENSE.txt", "NOTICE", "AUTHORS", "README.md")
# Shared-library names across the three target platforms, including the
# versioned `libfoo.so.1` form Linux uses.
LIBRARY_SUFFIXES = (".dylib", ".dll", ".so")


def wanted(name: str) -> bool:
    """True when a release-tree entry is part of the shipped runtime."""
    if name in EXECUTABLES or name in NOTICES:
        return True
    # `libggml.0.9.7.dylib` ends with a library suffix; `libfoo.so.1` does not.
    return name.endswith(LIBRARY_SUFFIXES) or ".so." in name


def copy_entry(source: Path, destination: Path) -> None:
    """Copy one entry, keeping a symlink a symlink.

    llama.cpp ships `libllama.dylib -> libllama.0.dylib -> libllama.0.0.8360.dylib`.
    Dereferencing that chain triples the archive; `follow_symlinks=False` keeps
    it one file plus two links.
    """
    target = destination / source.name
    if target.exists() or target.is_symlink():
        target.unlink()
    if source.is_symlink():
        os.symlink(os.readlink(source), target)
    else:
        shutil.copy2(source, target)


def stage(source: Path, destination: Path, max_bytes: int | None) -> tuple[list[str], list[str], int]:
    """Copy the allowlist from `source` into `destination`.

    Returns the kept and skipped names plus the staged byte count. Raises
    `SystemExit` when the server is missing, a kept symlink dangles, or the
    tree outgrows `max_bytes`.
    """
    if not source.is_dir():
        raise SystemExit(f"stage-llama-runtime: {source} is not a directory")
    destination.mkdir(parents=True, exist_ok=True)
    entries = sorted(source.iterdir(), key=lambda path: path.name)
    kept = [entry.name for entry in entries if wanted(entry.name)]
    skipped = [entry.name for entry in entries if not wanted(entry.name)]
    for entry in entries:
        if wanted(entry.name):
            copy_entry(entry, destination)

    server = next(
        (destination / name for name in EXECUTABLES if (destination / name).is_file()),
        None,
    )
    if server is None:
        raise SystemExit(
            f"stage-llama-runtime: {source} has no {' or '.join(EXECUTABLES)}"
        )
    if os.name != "nt":
        server.chmod(server.stat().st_mode | 0o111)
    for name in kept:
        link = destination / name
        if link.is_symlink() and not link.resolve().exists():
            raise SystemExit(
                f"stage-llama-runtime: {name} points at {os.readlink(link)}, "
                "which the allowlist did not stage"
            )

    total = sum(
        path.stat().st_size
        for path in destination.iterdir()
        if path.is_file() and not path.is_symlink()
    )
    if max_bytes is not None and total > max_bytes:
        raise SystemExit(
            f"stage-llama-runtime: {total} bytes exceeds the {max_bytes}-byte "
            "budget; the runtime tree grew (did a step copy the whole "
            "llama.cpp distribution?)"
        )
    return kept, skipped, total


def self_test() -> None:
    """Prove the filter, the symlink handling and every failure mode."""
    with tempfile.TemporaryDirectory() as temporary:
        source = Path(temporary) / "release"
        (source / "subdir").mkdir(parents=True)
        (source / "llama-server").write_bytes(b"#!server\n")
        (source / "llama-cli").write_bytes(b"#!cli\n")
        (source / "llama-quantize").write_bytes(b"#!quantize\n")
        (source / "libllama.dylib").write_bytes(b"\0" * 32)
        (source / "libllama.0.dylib").symlink_to("libllama.dylib")
        (source / "ggml-vulkan.dll").write_bytes(b"\0" * 16)
        (source / "libggml.so.1").write_bytes(b"\0" * 16)
        (source / "LICENSE").write_text("MIT\n", encoding="utf-8")
        (source / "README.md").write_text("readme\n", encoding="utf-8")
        (source / "ggml-vulkan.pdb").write_bytes(b"\0" * 16)

        destination = Path(temporary) / "staged"
        kept, skipped, total = stage(source, destination, None)

        assert kept == [
            "LICENSE",
            "README.md",
            "ggml-vulkan.dll",
            "libggml.so.1",
            "libllama.0.dylib",
            "libllama.dylib",
            "llama-server",
        ], kept
        assert skipped == [
            "ggml-vulkan.pdb",
            "llama-cli",
            "llama-quantize",
            "subdir",
        ], skipped
        assert not (destination / "llama-cli").exists()
        assert (destination / "libllama.0.dylib").is_symlink()
        assert (destination / "libllama.0.dylib").resolve().read_bytes() == b"\0" * 32
        # Only real files count: the symlink is not a second copy.
        assert total == 32 + 16 + 16 + len(b"MIT\n") + len(b"readme\n") + len(b"#!server\n"), total
        assert os.access(destination / "llama-server", os.X_OK)

        # A budget below the staged size is a build failure, not a warning.
        try:
            stage(source, Path(temporary) / "budget", total - 1)
        except SystemExit as failure:
            assert "budget" in str(failure)
        else:
            raise AssertionError("an over-budget tree staged without failing")

        # No server means the release would ship an unusable runtime.
        (source / "llama-server").unlink()
        try:
            stage(source, Path(temporary) / "missing", None)
        except SystemExit as failure:
            assert "llama-server" in str(failure)
        else:
            raise AssertionError("a tree without llama-server staged without failing")

    print("stage-llama-runtime: self-test passed")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, help="extracted llama.cpp release directory")
    parser.add_argument("--destination", type=Path, help="staging directory the package builder reads")
    parser.add_argument(
        "--max-bytes",
        type=int,
        help="fail when the staged tree exceeds this many bytes",
    )
    parser.add_argument("--self-test", action="store_true", help="run the filter tests")
    args = parser.parse_args(argv)

    if args.self_test:
        self_test()
        return 0
    if args.source is None or args.destination is None:
        parser.error("--source and --destination are required unless --self-test is given")
    kept, skipped, total = stage(args.source, args.destination, args.max_bytes)
    print(
        f"stage-llama-runtime: kept {len(kept)} files ({total} bytes), "
        f"skipped {len(skipped)}: {', '.join(skipped) or 'none'}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
