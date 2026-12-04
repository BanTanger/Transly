#!/usr/bin/env python3
"""Build and verify the bundled model catalog.

The catalog has three layers:

* ``catalog/sources/entries.json`` pins every upstream revision, the member
  paths, the license/template bundles and the minimum hardware rows. It is
  authored by hand and never contains a digest.
* ``catalog/evidence/<id>.json`` records where every member digest came from
  (``hf_lfs_oid``, ``pinned_download`` or ``controlled_build``). Those files
  are produced by pinned fetches; this script never goes online.
* ``catalog/models.json`` is the published array and ``catalog/blocked.json``
  the required-but-unpublishable rows. Both are generated here.

``--verify --offline`` rebuilds both artifacts in memory and fails when:

* a member, digest, license or minimum-hardware field is missing or mutated,
* a path, shard, aggregate, revision, source scheme or dependency is invalid,
* the checked-in ``models.json`` differs from the rebuild,
* a required design row is not published (exit code 2, coverage incomplete).

The script is deliberately offline and weight-free: weight digests come from
the upstream LFS oid at a pinned commit, small text members were downloaded
and hashed once, and controlled conversion artifacts are hashed locally.
Nothing here downloads model weights or invents a digest.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "catalog"

MANIFEST_PATH = CATALOG / "models.json"
BLOCKED_PATH = CATALOG / "blocked.json"
SCHEMA_PATH = CATALOG / "schema.json"
SOURCES_PATH = CATALOG / "sources" / "entries.json"
EVIDENCE_DIR = CATALOG / "evidence"

HEX64 = re.compile(r"^[a-f0-9]{64}$")
HEX40 = re.compile(r"^[a-f0-9]{40}$")
MANIFEST_ID = re.compile(r"^[a-z0-9][a-z0-9._-]{0,95}$")
GGUF_SHARD = re.compile(r"^(?P<prefix>.+)-(?P<index>[0-9]{5})-of-(?P<total>[0-9]{5})\.gguf$")

ROLES = {"translate", "asr", "ocr", "detect", "inpaint"}
ORIGIN_KINDS = {"huggingface", "modelscope", "local"}
PROVENANCES = {"catalog", "user_verified"}
RUNTIMES = {
    "llama.cpp",
    "sherpa-onnx",
    "whisper.cpp",
    "ctranslate2",
    "transformers",
    "onnxruntime",
    "torchscript",
}
FORMATS = {"gguf", "whisper-ggml", "onnx", "ctranslate2", "safetensors", "torchscript"}
QUANTS = {
    "Q4_K_M",
    "Q4_K_S",
    "IQ4_XS",
    "Q5_0",
    "Q8_0",
    "int8",
    "int8_float16",
    "fp16",
    "fp32",
}
FILE_KINDS = {"weights", "config", "tokenizer", "vocabulary", "license", "template"}
OSES = {"macos", "windows"}
ARCHES = {"aarch64", "x86_64"}
BACKENDS = {"metal", "cuda", "vulkan", "rocm", "cpu"}
CPU_FEATURES = {"avx2", "neon"}
TEMPLATE_MODES = {"none", "embedded_verified", "bundled"}
THINKING = {"off", "not_applicable"}

ROLE_RUNTIMES = {
    "translate": {"llama.cpp"},
    "asr": {"whisper.cpp", "sherpa-onnx", "ctranslate2", "onnxruntime"},
    "ocr": {"transformers", "onnxruntime", "torchscript"},
    "detect": {"onnxruntime", "transformers", "torchscript"},
    "inpaint": {"onnxruntime", "transformers", "torchscript"},
}
COMPAT = {
    ("llama.cpp", "gguf"): {"Q4_K_M", "Q4_K_S", "IQ4_XS", "Q5_0", "Q8_0"},
    ("whisper.cpp", "whisper-ggml"): {"fp16", "fp32"},
    ("ctranslate2", "ctranslate2"): {"int8_float16", "int8", "fp16"},
    ("transformers", "safetensors"): {"fp32", "fp16"},
    ("onnxruntime", "onnx"): {"int8", "int8_float16", "fp16", "fp32"},
    ("sherpa-onnx", "onnx"): {"int8", "fp32"},
    ("torchscript", "torchscript"): {"fp32"},
}
WINDOWS_RESERVED = {
    "con",
    "prn",
    "aux",
    "nul",
    *(f"com{i}" for i in range(1, 10)),
    *(f"lpt{i}" for i in range(1, 10)),
}
FLOATING_REVISIONS = {"main", "master", "latest", "dev", "head"}
PLACEHOLDERS = {"tbd", "todo", "placeholder", "unknown", "pending", "fixme", "n/a", "na"}


class Invalid(Exception):
    """A published catalog violation; exit code 1."""


class CoverageIncomplete(Exception):
    """Published entries are valid but a required design row is blocked; exit code 2."""


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise Invalid(f"{path.relative_to(ROOT)} is missing") from error
    except json.JSONDecodeError as error:
        raise Invalid(f"{path.relative_to(ROOT)} is not valid JSON: {error}") from error


def aggregate_sha256(files: list[dict]) -> str:
    digest = hashlib.sha256()
    for member in sorted(files, key=lambda item: item["path"].encode("utf-8")):
        digest.update(member["path"].encode("utf-8"))
        digest.update(b"\0")
        digest.update(str(member["size_bytes"]).encode("utf-8"))
        digest.update(b"\0")
        digest.update(member["sha256"].encode("utf-8"))
        digest.update(b"\n")
    return digest.hexdigest()


def check_member_path(entry_id: str, path: str) -> None:
    where = f"{entry_id}:{path!r}"
    if not isinstance(path, str) or not path:
        raise Invalid(f"{where}: empty path")
    if len(path.encode("utf-8")) > 180:
        raise Invalid(f"{where}: path exceeds 180 bytes")
    if "\0" in path:
        raise Invalid(f"{where}: NUL in path")
    if path.startswith("/"):
        raise Invalid(f"{where}: absolute path")
    if "\\" in path:
        raise Invalid(f"{where}: backslash separator")
    for segment in path.split("/"):
        if not segment:
            raise Invalid(f"{where}: empty segment")
        if segment in {".", ".."}:
            raise Invalid(f"{where}: '.' or '..' segment")
        if segment[-1] in {" ", "."}:
            raise Invalid(f"{where}: segment ends with space or dot")
        if any(ord(char) < 32 or char in '<>:"|?*' for char in segment):
            raise Invalid(f"{where}: character illegal on Windows")
        stem = segment.split(".", 1)[0].lower()
        if stem in WINDOWS_RESERVED:
            raise Invalid(f"{where}: Windows reserved name {segment!r}")


def check_casefold(paths: list[str], entry_id: str) -> None:
    seen: dict[str, str] = {}
    for path in paths:
        folded = path.casefold()
        if folded in seen:
            raise Invalid(f"{entry_id}: case-fold duplicate {seen[folded]!r} vs {path!r}")
        seen[folded] = path


def check_not_placeholder(value: str, field: str) -> None:
    if value.strip().lower() in PLACEHOLDERS:
        raise Invalid(f"{field} is a placeholder {value!r}")


def is_pinned_url(url: str) -> bool:
    if not url.startswith("https://"):
        return False
    return any(HEX40.match(part) for part in url.split("/"))


def validate_manifest(manifest: dict, evidence: dict, catalog_root: Path) -> None:
    entry_id = manifest.get("id")
    if not isinstance(entry_id, str) or not MANIFEST_ID.match(entry_id):
        raise Invalid(f"invalid manifest id {entry_id!r}")

    def require(condition: bool, message: str) -> None:
        if not condition:
            raise Invalid(f"{entry_id}: {message}")

    require(manifest.get("schema_version") == 1, "schema_version must be 1")
    family = manifest.get("family")
    require(isinstance(family, str) and 1 <= len(family) <= 96, "family must be 1..96 chars")
    role = manifest.get("role")
    require(role in ROLES, f"unknown role {role!r}")

    origin = manifest.get("origin", {})
    require(set(origin) == {"kind", "repo", "revision", "provenance"}, "origin fields")
    kind = origin.get("kind")
    require(kind in ORIGIN_KINDS, f"unknown origin.kind {kind!r}")
    repo = origin.get("repo")
    revision = origin.get("revision", "")
    require(isinstance(revision, str) and revision, "origin.revision is empty")
    require(origin.get("provenance") in PROVENANCES, "origin.provenance")
    if kind == "huggingface":
        require(isinstance(repo, str) and repo.count("/") == 1, "huggingface repo must be owner/name")
        require(bool(HEX40.match(revision)), "huggingface revision must be a full 40-hex commit")
    elif kind == "modelscope":
        require(isinstance(repo, str) and repo, "modelscope repo is required")
        require(revision.lower() not in FLOATING_REVISIONS, "floating revision rejected")
    else:
        require(repo is None, "local origin.repo must be null")
        require(bool(HEX64.match(revision)), "local revision must be the aggregate sha256")

    runtime = manifest.get("runtime")
    fmt = manifest.get("format")
    quant = manifest.get("quant")
    runtime_build = manifest.get("runtime_build")
    require(runtime in RUNTIMES, f"unknown runtime {runtime!r}")
    require(fmt in FORMATS, f"unknown format {fmt!r}")
    require(quant in QUANTS, f"unknown quant {quant!r}")
    require(isinstance(runtime_build, str) and runtime_build, "runtime_build is empty")
    check_not_placeholder(runtime_build, f"{entry_id}.runtime_build")
    require(
        runtime in ROLE_RUNTIMES[role],
        f"runtime {runtime!r} is not allowed for role {role!r}",
    )
    require(
        (runtime, fmt) in COMPAT and quant in COMPAT[(runtime, fmt)],
        f"runtime/format/quant {runtime}/{fmt}/{quant} is outside the bundled compatibility table",
    )
    architecture = manifest.get("architecture")
    require(isinstance(architecture, str) and architecture, "architecture is empty")

    files = manifest.get("files")
    require(isinstance(files, list) and files, "files must be non-empty")
    check_casefold([member.get("path", "") for member in files], entry_id)
    for member in files:
        path = member.get("path")
        check_member_path(entry_id, path)
        require(member.get("kind") in FILE_KINDS, f"{path}: unknown file kind")
        require(bool(HEX64.match(str(member.get("sha256", "")))), f"{path}: sha256 is not 64 lowercase hex")
        size = member.get("size_bytes")
        require(isinstance(size, int) and not isinstance(size, bool) and size >= 1, f"{path}: size_bytes")
        index = member.get("shard_index")
        count = member.get("shard_count")
        require(isinstance(index, int) and index >= 1, f"{path}: shard_index")
        require(isinstance(count, int) and count >= 1, f"{path}: shard_count")
        sources = member.get("sources")
        require(isinstance(sources, list), f"{path}: sources must be an array")
        require(len(sources) == len(set(sources)), f"{path}: duplicate sources")
        if kind == "local":
            require(sources == [], f"{path}: local members have no remote sources")
        else:
            require(sources, f"{path}: remote member needs at least one source")
            for url in sources:
                require(url.startswith("https://"), f"{path}: non-HTTPS source {url!r}")
                require(is_pinned_url(url), f"{path}: unpinned source {url!r}")
        require(
            member["sha256"] == evidence["members"].get(path, {}).get("sha256"),
            f"{path}: digest does not match catalog evidence",
        )
        require(
            size == evidence["members"].get(path, {}).get("size_bytes"),
            f"{path}: size does not match catalog evidence",
        )

    # Shard completeness: only a real GGUF split uses 1..N; everything else is 1/1.
    shard_groups: dict[tuple[str, int], list[int]] = {}
    for member in files:
        path, index, count = member["path"], member["shard_index"], member["shard_count"]
        weights = member["kind"] == "weights"
        if not (weights and fmt == "gguf" and count > 1):
            require(index == 1 and count == 1, f"{path}: non-shard member must use index/count 1")
            continue
        match = GGUF_SHARD.match(path)
        require(bool(match), f"{path}: GGUF shard name must match *-0000i-of-0000N.gguf")
        require(int(match.group("index")) == index, f"{path}: shard index disagrees with name")
        require(int(match.group("total")) == count, f"{path}: shard count disagrees with name")
        shard_groups.setdefault((match.group("prefix"), count), []).append(index)
    for (prefix, count), indexes in shard_groups.items():
        require(sorted(indexes) == list(range(1, count + 1)), f"{prefix}: shard set does not cover 1..{count}")

    size_bytes = manifest.get("size_bytes")
    require(isinstance(size_bytes, int) and size_bytes >= 1, "size_bytes")
    require(size_bytes == sum(member["size_bytes"] for member in files), "size_bytes != sum(files.size_bytes)")
    digest = manifest.get("aggregate_sha256")
    require(isinstance(digest, str) and bool(HEX64.match(digest)), "aggregate_sha256 must be 64 hex")
    require(digest == aggregate_sha256(files), "aggregate_sha256 does not match the aggregate rule")

    paths = {member["path"] for member in files}
    entrypoint = manifest.get("entrypoint")
    require(isinstance(entrypoint, str) and entrypoint in paths, "entrypoint must reference a member")

    license_info = manifest.get("license", {})
    require(
        set(license_info)
        == {
            "code_id",
            "weights_id",
            "text_path",
            "text_sha256",
            "source_url",
            "requires_acceptance",
            "restrictions",
        },
        "license fields",
    )
    for key in ("code_id", "weights_id", "source_url"):
        require(isinstance(license_info.get(key), str) and license_info[key], f"license.{key} is empty")
    for key in ("code_id", "weights_id"):
        check_not_placeholder(license_info[key], f"{entry_id}.license.{key}")
    require(license_info["source_url"].startswith("https://"), "license.source_url must be HTTPS")
    text_path = license_info.get("text_path")
    require(text_path in paths, "license.text_path must reference a member")
    text_member = next(member for member in files if member["path"] == text_path)
    require(text_member["kind"] == "license", "license.text_path must reference a license member")
    require(license_info.get("text_sha256") == text_member["sha256"], "license.text_sha256 != member digest")
    require(isinstance(license_info.get("requires_acceptance"), bool), "license.requires_acceptance")
    restrictions = license_info.get("restrictions")
    require(
        isinstance(restrictions, list)
        and all(isinstance(item, str) and item for item in restrictions),
        "license.restrictions must be non-empty strings",
    )

    hardware = manifest.get("minimum_hardware")
    require(isinstance(hardware, list) and hardware, "minimum_hardware must be non-empty")
    for row in hardware:
        require(set(row) == {"os", "arch", "backend", "ram_bytes", "available_ram_bytes", "device_budget_bytes", "ctx_limit", "cpu_features"}, "minimum_hardware fields")
        require(row["os"] in OSES and row["arch"] in ARCHES, "minimum_hardware os/arch")
        require(row["backend"] in BACKENDS, "minimum_hardware backend")
        for key in ("ram_bytes", "available_ram_bytes", "ctx_limit"):
            require(isinstance(row[key], int) and row[key] >= 0, f"minimum_hardware {key}")
        require(row["ram_bytes"] >= 1 and row["available_ram_bytes"] >= 1, "minimum_hardware RAM must be positive")
        require(row["available_ram_bytes"] <= row["ram_bytes"], "available_ram_bytes exceeds ram_bytes")
        require(isinstance(row["device_budget_bytes"], int) and row["device_budget_bytes"] >= 0, "device_budget_bytes")
        if row["backend"] == "cpu":
            require(row["device_budget_bytes"] == 0, "CPU rows must have device_budget_bytes 0")
        else:
            require(row["device_budget_bytes"] >= 1, "GPU rows need a positive device budget")
        require(
            isinstance(row["cpu_features"], list)
            and len(row["cpu_features"]) == len(set(row["cpu_features"]))
            and all(item in CPU_FEATURES for item in row["cpu_features"]),
            "cpu_features",
        )

    template = manifest.get("chat_template", {})
    require(
        set(template) == {"mode", "template_id", "sha256", "thinking", "max_context_tokens"},
        "chat_template fields",
    )
    require(template.get("mode") in TEMPLATE_MODES, "chat_template.mode")
    require(template.get("thinking") in THINKING, "chat_template.thinking")
    require(isinstance(template.get("max_context_tokens"), int), "chat_template.max_context_tokens")
    if role == "translate":
        require(runtime == "llama.cpp" and fmt == "gguf", "translate entries must be llama.cpp + gguf")
        require(template["mode"] in {"bundled", "embedded_verified"}, "translate template must be verified")
        require(isinstance(template.get("template_id"), str) and template["template_id"], "template_id is required")
        check_not_placeholder(template["template_id"], f"{entry_id}.chat_template.template_id")
        require(bool(HEX64.match(str(template.get("sha256")))), "template sha256 is required")
        require(template["thinking"] == "off", "translate thinking must be off")
        require(template["max_context_tokens"] > 0, "translate max_context_tokens must be positive")
    else:
        require(template["mode"] == "none", "non-translate template mode must be none")
        require(template.get("template_id") is None and template.get("sha256") is None, "non-translate template id/hash must be null")
        require(template["thinking"] == "not_applicable", "non-translate thinking must be not_applicable")
        require(template["max_context_tokens"] == 0, "non-translate max_context_tokens must be 0")

    dependencies = manifest.get("dependencies")
    require(isinstance(dependencies, list) and len(dependencies) == len(set(dependencies)), "dependencies")
    for dependency in dependencies:
        require(isinstance(dependency, str) and dependency, "dependency id")
        require(dependency != entry_id, "dependency self-reference")


def check_dependencies(published: dict[str, dict]) -> None:
    for entry_id, manifest in published.items():
        for dependency in manifest["dependencies"]:
            if dependency not in published:
                raise Invalid(f"{entry_id}: depends on unpublished entry {dependency!r}")
    visiting: list[str] = []
    done: set[str] = set()

    def walk(node: str) -> None:
        if node in done:
            return
        if node in visiting:
            cycle = " -> ".join(visiting[visiting.index(node):] + [node])
            raise Invalid(f"dependency cycle: {cycle}")
        visiting.append(node)
        for dependency in published[node]["dependencies"]:
            walk(dependency)
        visiting.pop()
        done.add(node)

    for entry_id in published:
        walk(entry_id)


def build_models(sources: dict, catalog_root: Path) -> tuple[list[dict], list[dict]]:
    published: list[dict] = []
    blocked: list[dict] = []
    seen: set[str] = set()

    for entry in sources["entries"]:
        entry_id = entry["id"]
        if entry_id in seen:
            raise Invalid(f"duplicate entry id {entry_id!r}")
        seen.add(entry_id)
        evidence_path = EVIDENCE_DIR / f"{entry_id}.json"
        evidence = load_json(evidence_path)

        members = []
        for member in entry["members"]:
            record = evidence["members"].get(member["path"])
            if record is None:
                raise Invalid(f"{entry_id}:{member['path']}: no catalog evidence record")
            digest_source = record.get("digest_source")
            if member["kind"] == "weights":
                allowed = {"hf_lfs_oid", "controlled_build"}
            else:
                allowed = {"pinned_download", "controlled_build"}
            if digest_source not in allowed:
                raise Invalid(f"{entry_id}:{member['path']}: digest_source {digest_source!r} not allowed for {member['kind']}")
            sha = record.get("sha256")
            if not isinstance(sha, str) or not HEX64.match(sha):
                raise Invalid(f"{entry_id}:{member['path']}: evidence digest is not 64 hex")
            if digest_source == "controlled_build":
                # The artifact is a build output outside git. A fresh checkout
                # verifies the checked-in receipt and the reproducible recipe;
                # the controlled builder proves the bytes when it runs.
                build = evidence.get("build")
                if not isinstance(build, dict):
                    raise Invalid(f"{entry_id}:{member['path']}: evidence has no controlled build block")
                receipt_ref = build.get("receipt")
                if not isinstance(receipt_ref, str) or not receipt_ref:
                    raise Invalid(f"{entry_id}:{member['path']}: controlled build has no receipt")
                receipt_path = (ROOT / receipt_ref).resolve()
                if ROOT.resolve() not in receipt_path.parents:
                    raise Invalid(f"{entry_id}:{member['path']}: receipt escapes the repository")
                receipt = load_json(receipt_path)
                if receipt.get("schema") != "transly.t07.conversion/1":
                    raise Invalid(f"{entry_id}:{member['path']}: unknown receipt schema")
                if receipt.get("model_id") != entry_id:
                    raise Invalid(f"{entry_id}:{member['path']}: receipt belongs to {receipt.get('model_id')!r}")
                if not isinstance(receipt.get("origin"), dict) or not receipt["origin"]:
                    raise Invalid(f"{entry_id}:{member['path']}: receipt has no pinned origin")
                if not isinstance(receipt.get("toolchain"), dict) or not receipt["toolchain"]:
                    raise Invalid(f"{entry_id}:{member['path']}: receipt has no toolchain")
                receipt_build = receipt.get("build")
                if receipt_build is not None:
                    if (
                        not isinstance(receipt_build, dict)
                        or receipt_build.get("recipe") != build.get("recipe")
                        or receipt_build.get("recipe_sha256") != build.get("recipe_sha256")
                    ):
                        raise Invalid(f"{entry_id}:{member['path']}: receipt build block disagrees with evidence")
                outputs = receipt.get("output_members") or receipt.get("members") or []
                recorded = next(
                    (item for item in outputs if item.get("path") == member["path"]),
                    None,
                )
                if (
                    not isinstance(recorded, dict)
                    or recorded.get("sha256") != sha
                    or recorded.get("size_bytes") != record.get("size_bytes")
                ):
                    raise Invalid(f"{entry_id}:{member['path']}: receipt does not match the evidence digest")
                if member["kind"] == "license":
                    rights = receipt.get("rights") or {}
                    license_text = rights.get("license_text") or {}
                    if license_text.get("sha256") != sha:
                        raise Invalid(f"{entry_id}:{member['path']}: receipt license digest mismatch")
                    if rights.get("weights_id") != entry["license"]["weights_id"]:
                        raise Invalid(f"{entry_id}:{member['path']}: receipt weights license differs from the manifest")
                recipe = build.get("recipe")
                if not isinstance(recipe, str) or not recipe:
                    raise Invalid(f"{entry_id}:{member['path']}: evidence has no conversion recipe")
                recipe_path = (ROOT / recipe).resolve()
                if ROOT.resolve() not in recipe_path.parents or not recipe_path.is_file():
                    raise Invalid(f"{entry_id}:{member['path']}: conversion recipe {recipe!r} is missing")
                if sha256_file(recipe_path) != build.get("recipe_sha256"):
                    raise Invalid(f"{entry_id}:{member['path']}: conversion recipe digest mismatch")
                artifact = record.get("artifact")
                if isinstance(artifact, str) and artifact:
                    artifact_path = (ROOT / artifact).resolve()
                    if ROOT.resolve() not in artifact_path.parents:
                        raise Invalid(f"{entry_id}:{member['path']}: artifact path escapes the repository")
                    if artifact_path.is_file() and sha256_file(artifact_path) != sha:
                        raise Invalid(f"{entry_id}:{member['path']}: local artifact digest mismatch")
            else:
                if record.get("url") not in member["sources"]:
                    raise Invalid(f"{entry_id}:{member['path']}: evidence URL is not a member source")
            if not isinstance(record.get("size_bytes"), int) or record["size_bytes"] < 1:
                raise Invalid(f"{entry_id}:{member['path']}: evidence size_bytes")
            members.append(
                {
                    "path": member["path"],
                    "kind": member["kind"],
                    "sha256": sha,
                    "size_bytes": record["size_bytes"],
                    "shard_index": member["shard_index"],
                    "shard_count": member["shard_count"],
                    "sources": list(member["sources"]),
                }
            )

        license_source = entry["license"]
        bundle = catalog_root / license_source["bundle"]
        if not bundle.is_file():
            raise Invalid(f"{entry_id}: license bundle {license_source['bundle']!r} is missing")
        bundle_sha = sha256_file(bundle)
        license_member = next((member for member in members if member["path"] == license_source["text_path"]), None)
        if license_member is None:
            raise Invalid(f"{entry_id}: license.text_path does not reference a member")
        if license_member["sha256"] != bundle_sha:
            raise Invalid(f"{entry_id}: bundled license digest {bundle_sha} != member digest {license_member['sha256']}")

        template_source = entry["chat_template"]
        template = {
            "mode": template_source["mode"],
            "template_id": template_source.get("template_id"),
            "sha256": None,
            "thinking": template_source["thinking"],
            "max_context_tokens": template_source["max_context_tokens"],
        }
        if template_source["mode"] == "bundled":
            template_path = catalog_root / template_source["file"]
            if not template_path.is_file():
                raise Invalid(f"{entry_id}: template bundle {template_source['file']!r} is missing")
            if template_path.stat().st_size == 0:
                raise Invalid(f"{entry_id}: template bundle is empty")
            template["sha256"] = sha256_file(template_path)
        elif template_source["mode"] == "embedded_verified":
            template["sha256"] = template_source.get("sha256")
        elif template_source["mode"] == "none":
            template["sha256"] = None

        origin = dict(entry["origin"])
        aggregate = aggregate_sha256(members)
        if origin["kind"] == "local":
            # Design 16 section 2 rule 4: a local revision is the imported
            # content aggregate, computed here rather than authored.
            origin["revision"] = aggregate

        manifest = {
            "schema_version": 1,
            "id": entry_id,
            "family": entry["family"],
            "role": entry["role"],
            "origin": origin,
            "architecture": entry["architecture"],
            "runtime": entry["runtime"],
            "runtime_build": entry["runtime_build"],
            "format": entry["format"],
            "quant": entry["quant"],
            "files": members,
            "size_bytes": sum(member["size_bytes"] for member in members),
            "aggregate_sha256": aggregate,
            "license": {
                "code_id": license_source["code_id"],
                "weights_id": license_source["weights_id"],
                "text_path": license_source["text_path"],
                "text_sha256": bundle_sha,
                "source_url": license_source["source_url"],
                "requires_acceptance": license_source["requires_acceptance"],
                "restrictions": list(license_source["restrictions"]),
            },
            "minimum_hardware": entry["minimum_hardware"],
            "chat_template": template,
            "entrypoint": entry["entrypoint"],
            "dependencies": list(entry["dependencies"]),
        }
        validate_manifest(manifest, evidence, catalog_root)
        published.append(manifest)

    for entry in sources["blocked"]:
        entry_id = entry["id"]
        if entry_id in seen:
            raise Invalid(f"entry {entry_id!r} is both published and blocked")
        seen.add(entry_id)
        blocked.append({"id": entry_id, "role": entry.get("role"), "blocked": entry["blocked"]})

    published.sort(key=lambda item: item["id"])
    blocked.sort(key=lambda item: item["id"])
    check_dependencies({manifest["id"]: manifest for manifest in published})
    return published, blocked


def check_coverage(sources: dict, published: list[dict], blocked: list[dict]) -> None:
    published_ids = {manifest["id"] for manifest in published}
    blocked_ids = {entry["id"] for entry in blocked}
    missing = [entry_id for entry_id in sources["required_ids"] if entry_id not in published_ids | blocked_ids]
    if missing:
        raise Invalid(f"required catalog rows are neither published nor recorded as blocked: {missing}")
    if blocked:
        details = "; ".join(f"{entry['id']}: {entry['blocked']['reason']}" for entry in blocked)
        raise CoverageIncomplete(f"{len(blocked)} required design row(s) blocked: {details}")


def write_outputs(published: list[dict], blocked: list[dict]) -> None:
    MANIFEST_PATH.write_text(json.dumps(published, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    BLOCKED_PATH.write_text(
        json.dumps({"schema_version": 1, "entries": blocked}, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )


def verify_outputs(published: list[dict], blocked: list[dict]) -> None:
    if not MANIFEST_PATH.is_file():
        raise Invalid("catalog/models.json is missing; run the builder without --verify")
    if load_json(MANIFEST_PATH) != published:
        raise Invalid("catalog/models.json is stale or hand-edited; rebuild it with the builder")
    if not BLOCKED_PATH.is_file():
        raise Invalid("catalog/blocked.json is missing; run the builder")
    if load_json(BLOCKED_PATH) != {"schema_version": 1, "entries": blocked}:
        raise Invalid("catalog/blocked.json is stale or hand-edited; rebuild it with the builder")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", action="store_true", help="validate the checked-in catalog")
    parser.add_argument("--offline", action="store_true", help="accepted and required with --verify; enforces no network access")
    args = parser.parse_args()
    if args.verify and not args.offline:
        parser.error("--verify requires --offline: the catalog build never fetches weights or metadata")

    try:
        sources = load_json(SOURCES_PATH)
        schema = load_json(SCHEMA_PATH)
        if schema.get("$schema") != "https://json-schema.org/draft/2020-12/schema":
            raise Invalid("catalog/schema.json is not the Draft 2020-12 schema")
        published, blocked = build_models(sources, CATALOG)
        if not args.verify:
            write_outputs(published, blocked)
        else:
            verify_outputs(published, blocked)
        print(f"{len(published)} published manifest(s), {len(blocked)} blocked required row(s)")
        for manifest in published:
            print(f"  published {manifest['id']} {manifest['size_bytes']} bytes {manifest['aggregate_sha256']}")
        for entry in blocked:
            print(f"  blocked   {entry['id']}: {entry['blocked']['reason']}")
        check_coverage(sources, published, blocked)
    except Invalid as error:
        print(f"catalog invalid: {error}", file=sys.stderr)
        return 1
    except CoverageIncomplete as error:
        print(f"catalog coverage incomplete: {error}", file=sys.stderr)
        return 2
    print("catalog verified: every published member, digest, license and hardware row is intact")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
