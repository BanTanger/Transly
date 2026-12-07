#!/usr/bin/env python3
"""Run bounded properties on an isolated copy of the current Rust workspace."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

SKILL = Path(__file__).resolve().parent
ROOT = SKILL.parents[2]
TOOLCHAIN = "1.95.0"
GUARD = '''        if translation.target_lang != document.target_lang {
            return Err(invalid("translation", "INVALID_ARGUMENT"));
        }
'''
ROLLBACK = '''        Err(error) => {
            drop(writer);
            Err(error)
        }
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="also prove both scratch mutants fail, then restore and rerun")
    args = parser.parse_args()
    evidence = SKILL / "evidence"
    evidence.mkdir(exist_ok=True)
    command = ["cargo", "+" + TOOLCHAIN, "test", "--offline", "--locked", "-p", "transly-store",
               "--test", "verify_target_language", "--", "--nocapture", "--test-threads=1"]
    outcomes = []
    with tempfile.TemporaryDirectory(prefix="transly-language-check-") as temporary:
        scratch = Path(temporary)
        for name in ["Cargo.toml", "Cargo.lock"]:
            shutil.copy2(ROOT / name, scratch / name)
        for name in ["crates", "src-tauri", "tools/driver"]:
            shutil.copytree(ROOT / name, scratch / name,
                            ignore=shutil.ignore_patterns("target", ".git", ".env*", "node_modules"))
        tests = scratch / "crates/store/tests"
        shutil.copy2(SKILL / "check.rs", tests / "verify_target_language.rs")
        shutil.copy2(SKILL / "fixtures.rs", tests / "verify_target_language_fixtures.rs")
        # Keep tool caches readable, but give any HOME-relative app data a fresh root.
        env = os.environ.copy()
        home = Path.home()
        env["CARGO_HOME"] = env.get("CARGO_HOME", str(home / ".cargo"))
        env["RUSTUP_HOME"] = env.get("RUSTUP_HOME", str(home / ".rustup"))
        env["HOME"] = str(scratch / "home")
        Path(env["HOME"]).mkdir()
        identity = hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
        env["CARGO_TARGET_DIR"] = str(Path(tempfile.gettempdir()) / ("transly-language-target-" + identity))
        tool_versions = subprocess.check_output(["cargo", "+" + TOOLCHAIN, "--version"], env=env, text=True).strip()
        rust_version = subprocess.check_output(["rustc", "+" + TOOLCHAIN, "--version"], env=env, text=True).strip()

        def run(name, expected_marker=None):
            print("RUN", name, " ".join(command), flush=True)
            completed = subprocess.run(command, cwd=scratch, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            (evidence / (name + ".log")).write_text(completed.stdout)
            print(completed.stdout, end="", flush=True)
            outcomes.append({"name": name, "exit_code": completed.returncode, "expected_marker": expected_marker})
            if expected_marker:
                if completed.returncode == 0 or expected_marker not in completed.stdout:
                    raise SystemExit("SELF-TEST FAILED: mutant did not fail at " + expected_marker)
            elif completed.returncode != 0:
                raise SystemExit("CHECK FAILED: see " + str(evidence / (name + ".log")))

        run("baseline")
        if args.self_test:
            mutations = [
                ("missing-language-guard", scratch / "crates/store/src/database/write.rs", GUARD, "", "LANGUAGE_REJECTION"),
                ("commit-on-error", scratch / "crates/store/src/database/mod.rs", ROLLBACK,
                 ROLLBACK.replace("drop(writer);", "writer.commit()?;"), "ATOMIC_ROLLBACK"),
            ]
            for name, path, before, after, marker in mutations:
                original = path.read_text()
                if original.count(before) != 1:
                    raise SystemExit("MODEL DRIFT: inspect scratch mutation anchor in " + str(path.relative_to(scratch)))
                try:
                    path.write_text(original.replace(before, after, 1))
                    run(name, marker)
                finally:
                    path.write_text(original)
            run("restored")
        sources = ["Cargo.lock", "crates/store/src/database/write.rs", "crates/store/src/database/mod.rs",
                   "crates/store/src/queries/mod.rs", "crates/core/src/entities.rs", "crates/core/src/values.rs"]
        record = {
            "command": command, "cargo": tool_versions, "rustc": rust_version,
            "coverage": {"language_matrix": 196, "operation_traces": 168, "max_trace_length": 3},
            "source_sha256": {name: hashlib.sha256((scratch / name).read_bytes()).hexdigest() for name in sources},
            "outcomes": outcomes, "scratch_removed_on_exit": True,
        }
        (evidence / "latest.json").write_text(json.dumps(record, indent=2) + "\n")
        if args.self_test:
            (evidence / "self-test.json").write_text(json.dumps(record, indent=2) + "\n")
    print("PASS: real-code bounded target-language properties; evidence:", evidence)


if __name__ == "__main__":
    main()
