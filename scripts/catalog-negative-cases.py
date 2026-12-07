#!/usr/bin/env python3
"""Negative cases for the catalog builder: every mutation must fail --verify.

The builder and the Rust validator implement the same manifest policy twice, so
"it fails the runtime test" is not enough. This script mutates a temporary copy
of `catalog/` and asserts the offline builder exits 1 for each case, and 0 for
an unmodified copy. It never touches the working tree.

Usage:
    python3 scripts/catalog-negative-cases.py
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ENTRIES = "catalog/sources/entries.json"
EVIDENCE = "catalog/evidence"


class Case:
    def __init__(self, name: str, mutate) -> None:
        self.name = name
        self.mutate = mutate


def main() -> int:
    workspace = Path(tempfile.mkdtemp(prefix="transly-catalog-cases-"))
    try:
        shutil.copytree(ROOT / "catalog", workspace / "catalog")
        (workspace / "scripts").mkdir()
        shutil.copy2(
            ROOT / "scripts" / "build-model-catalog.py",
            workspace / "scripts" / "build-model-catalog.py",
        )
        pristine = Path(tempfile.mkdtemp(prefix="transly-catalog-pristine-"))
        try:
            shutil.copytree(workspace / "catalog", pristine / "catalog")
            shutil.copytree(workspace / "scripts", pristine / "scripts")
            return run_cases(workspace, pristine)
        finally:
            shutil.rmtree(pristine, ignore_errors=True)
    finally:
        shutil.rmtree(workspace, ignore_errors=True)


def run_cases(workspace: Path, pristine: Path) -> int:
    def reset() -> None:
        for name in ("catalog", "scripts"):
            target = workspace / name
            shutil.rmtree(target)
            shutil.copytree(pristine / name, target)

    def load(relative: str):
        return json.loads((workspace / relative).read_text(encoding="utf-8"))

    def save(relative: str, data) -> None:
        (workspace / relative).write_text(
            json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )

    def entry(data, entry_id: str):
        return next(item for item in data["entries"] if item["id"] == entry_id)

    def verify() -> tuple[int, str]:
        result = subprocess.run(
            [sys.executable, "scripts/build-model-catalog.py", "--verify", "--offline"],
            cwd=workspace,
            capture_output=True,
            text=True,
        )
        output = (result.stderr or result.stdout).strip().splitlines()
        return result.returncode, output[-1] if output else ""

    def drop_member() -> None:
        data = load(ENTRIES)
        item = entry(data, "qwen3-8b-q4_k_m")
        item["members"] = [m for m in item["members"] if m["kind"] != "weights"]
        save(ENTRIES, data)

    def drop_license_member() -> None:
        data = load(ENTRIES)
        item = entry(data, "lama-onnx")
        item["members"] = [m for m in item["members"] if m["kind"] != "license"]
        save(ENTRIES, data)

    def forge_digest() -> None:
        relative = f"{EVIDENCE}/qwen3-8b-q4_k_m.json"
        data = load(relative)
        data["members"]["Qwen3-8B-Q4_K_M.gguf"]["sha256"] = "0" * 64
        save(relative, data)

    def malformed_digest() -> None:
        relative = f"{EVIDENCE}/sensevoice-small-int8.json"
        data = load(relative)
        path = next(p for p, m in data["members"].items() if m["digest_source"] == "hf_lfs_oid")
        data["members"][path]["sha256"] = "not-a-digest"
        save(relative, data)

    def placeholder_license() -> None:
        data = load(ENTRIES)
        entry(data, "qwen3-4b-q4_k_m")["license"]["weights_id"] = "tbd"
        save(ENTRIES, data)

    def drop_hardware_field() -> None:
        data = load(ENTRIES)
        entry(data, "qwen3-8b-q4_k_s")["minimum_hardware"][0].pop("ram_bytes")
        save(ENTRIES, data)

    def empty_hardware() -> None:
        data = load(ENTRIES)
        entry(data, "manga-ocr-base")["minimum_hardware"] = []
        save(ENTRIES, data)

    def forge_template() -> None:
        data = load(ENTRIES)
        entry(data, "qwen3-8b-q4_k_m")["chat_template"]["sha256"] = "0" * 64
        save(ENTRIES, data)

    def rewrite_hunyuan_license() -> None:
        data = load(ENTRIES)
        entry(data, "hunyuan-mt-7b-q4_k_m")["license"]["weights_id"] = "Apache-2.0"
        save(ENTRIES, data)

    def private_use_without_acceptance() -> None:
        data = load(ENTRIES)
        entry(data, "comic-text-detector-onnx")["license"]["requires_acceptance"] = False
        save(ENTRIES, data)

    def placeholder_tree_api() -> None:
        relative = f"{EVIDENCE}/lama-onnx.json"
        data = load(relative)
        data["commit"] = ""
        data["tree_api"] = "https://huggingface.co/api/models/None/tree/?recursive=true"
        save(relative, data)

    def evidence_key_drift() -> None:
        relative = f"{EVIDENCE}/rapidocr-ppocrv5-onnx.json"
        data = load(relative)
        data["notes"] = "extra"
        save(relative, data)

    def fetch_pin_drift() -> None:
        relative = f"{EVIDENCE}/manga-ocr-base.json"
        data = load(relative)
        data["build"]["fetch_script_sha256"] = "0" * 64
        save(relative, data)

    def non_ascii_path() -> None:
        data = load(ENTRIES)
        members = entry(data, "qwen3-8b-q4_k_s")["members"]
        original = members[0]["path"]
        members[0]["path"] = "ß.gguf"
        save(ENTRIES, data)
        relative = f"{EVIDENCE}/qwen3-8b-q4_k_s.json"
        evidence = load(relative)
        evidence["members"]["ß.gguf"] = evidence["members"].pop(original)
        save(relative, evidence)

    def receipt_origin_drift() -> None:
        relative = f"{EVIDENCE}/manga-ocr-base.json"
        data = load(relative)
        revision = "a" * 40
        data["origin"]["revision"] = revision
        data["commit"] = revision
        data["tree_api"] = (
            "https://huggingface.co/api/models/kha-white/manga-ocr-base/tree/"
            f"{revision}?recursive=true"
        )
        save(relative, data)

    cases = [
        Case("delete a member", drop_member),
        Case("delete the license member", drop_license_member),
        Case("forge a member digest", forge_digest),
        Case("malformed member digest", malformed_digest),
        Case("placeholder license field", placeholder_license),
        Case("drop a minimum-hardware field", drop_hardware_field),
        Case("empty minimum hardware", empty_hardware),
        Case("forge the template digest", forge_template),
        Case("rewrite the Hunyuan license", rewrite_hunyuan_license),
        Case("private-use without acceptance", private_use_without_acceptance),
        Case("placeholder tree_api", placeholder_tree_api),
        Case("evidence key drift", evidence_key_drift),
        Case("fetch pin drift", fetch_pin_drift),
        Case("non-ASCII member path", non_ascii_path),
        Case("receipt upstream drift", receipt_origin_drift),
    ]

    failures = 0
    for case in cases:
        reset()
        case.mutate()
        code, message = verify()
        if code == 1:
            print(f"ok    {case.name}: {message}")
        else:
            failures += 1
            print(f"FAIL  {case.name}: exit={code} {message}")

    reset()
    code, message = verify()
    print(f"baseline exit={code}: {message}")
    if code != 0:
        failures += 1
        print("FAIL  the unmodified catalog no longer verifies")

    print(f"{len(cases) + 1 - failures}/{len(cases) + 1} cases behaved as required")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
