"""Load and validate the authoritative contract source emitted by transly-core.

The generator consumes three core-produced files:

* ``contracts/schema.json``    JSON Schema 2020-12 with named types in ``$defs``
                               (or legacy ``definitions``) plus an ``x-transly`` block
                               naming the public contracts and the declarative rules
                               that JSON Schema cannot express.
* ``contracts/fixtures.json``  Shared valid/invalid cases, one per named contract.
* ``contracts/default-settings.json``  Canonical default Settings value.

Anything outside the agreed subset fails loudly. Stale or drifting inputs are never
silently accepted.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Mapping

SUPPORTED_RULE_KINDS = frozenset({"stage_path", "stage_trace", "state_transition", "unit_ids"})
SUPPORTED_FORMATS = frozenset(
    {
        "uuid",
        "date-time",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uint",
        "int8",
        "int16",
        "int32",
        "int64",
        "int",
        "float",
        "double",
    }
)
RULE_KEYS = frozenset({"contract", "kind"})
FIXTURE_KEYS = frozenset({"name", "type", "valid", "value"})
SCHEMA_ID_FALLBACK = "transly://schemas/contracts/generated"


class ContractSourceError(ValueError):
    """Raised when the core-produced contract source violates the agreed shape."""


@dataclass(frozen=True)
class Rule:
    contract: str
    kind: str


@dataclass(frozen=True)
class ContractSource:
    schema: Mapping[str, object]
    defs_key: str
    defs: Mapping[str, Mapping[str, object]]
    contracts: tuple[str, ...]
    rules: tuple[Rule, ...]
    stage_paths: Mapping[str, tuple[tuple[str, ...], ...]]
    state_transitions: tuple[tuple[str, str], ...]
    formats: tuple[str, ...]
    schema_id: str


@dataclass(frozen=True)
class Fixture:
    name: str
    contract: str
    valid: bool
    value: object


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise ContractSourceError(message)


def _is_identifier(value: str) -> bool:
    return bool(value) and value.isidentifier() and not value.startswith("_")


def _format_names(value: object) -> Iterable[str]:
    if isinstance(value, list):
        for item in value:
            yield from _format_names(item)
    elif isinstance(value, dict):
        for key, item in value.items():
            if key == "format" and isinstance(item, str):
                yield item
            elif isinstance(item, (dict, list)):
                yield from _format_names(item)


def _ref_targets(value: object) -> Iterable[str]:
    if isinstance(value, list):
        for item in value:
            yield from _ref_targets(item)
    elif isinstance(value, dict):
        for key, item in value.items():
            if key == "$ref" and isinstance(item, str):
                yield item
            elif isinstance(item, (dict, list)):
                yield from _ref_targets(item)


def _parse_rule_entry(entry: object, contracts: tuple[str, ...], x: Mapping[str, object]) -> Rule:
    _require(isinstance(entry, dict), "x-transly.invariants entries must be objects")
    assert isinstance(entry, dict)
    unknown = set(entry) - RULE_KEYS
    _require(not unknown, f"x-transly.invariants entry has unknown keys: {sorted(unknown)}")
    contract = entry.get("contract")
    kind = entry.get("kind")
    _require(isinstance(contract, str) and bool(contract), "invariant.contract must be a string")
    _require(isinstance(kind, str) and bool(kind), "invariant.kind must be a string")
    assert isinstance(contract, str) and isinstance(kind, str)
    _require(contract in contracts, f"invariant contract {contract!r} is not in x-transly.contracts")
    _require(kind in SUPPORTED_RULE_KINDS, f"unsupported invariant kind {kind!r}")
    if kind == "stage_path":
        _require("stage_paths" in x, "stage_path invariants require x-transly.stage_paths")
    if kind == "state_transition":
        _require("state_transitions" in x, "state_transition invariants require x-transly.state_transitions")
    return Rule(contract=contract, kind=kind)


def parse_source(schema: object) -> ContractSource:
    _require(isinstance(schema, dict), "contracts/schema.json must be a JSON object")
    assert isinstance(schema, dict)

    defs_key = "$defs" if isinstance(schema.get("$defs"), dict) else "definitions" if isinstance(schema.get("definitions"), dict) else None
    _require(defs_key is not None, "contracts/schema.json must declare named types in $defs")
    assert defs_key is not None
    raw_defs = schema[defs_key]
    assert isinstance(raw_defs, dict)
    _require(bool(raw_defs), "contracts/schema.json must declare at least one named type")
    for name, node in raw_defs.items():
        _require(_is_identifier(name), f"named type {name!r} must be a TypeScript/Python identifier")
        _require(isinstance(node, dict), f"named type {name!r} must be a JSON object")
    for ref in _ref_targets(schema):
        _require(ref.startswith("#/"), f"external $ref {ref!r} is not supported; keep refs inside schema.json")
    formats = tuple(sorted(set(_format_names(schema))))
    unsupported = sorted(set(formats) - SUPPORTED_FORMATS)
    _require(not unsupported, f"unsupported JSON Schema formats {unsupported}; use patterns or a supported format")

    x = schema.get("x-transly")
    _require(isinstance(x, dict), "contracts/schema.json must declare x-transly metadata")
    assert isinstance(x, dict)
    unknown_x = set(x) - {
        "schema_version",
        "contracts",
        "invariants",
        "stage_paths",
        "stage_traces",
        "state_transitions",
    }
    _require(not unknown_x, f"x-transly has unknown keys: {sorted(unknown_x)}")
    if "schema_version" in x:
        _require(
            isinstance(x["schema_version"], int) and not isinstance(x["schema_version"], bool),
            "x-transly.schema_version must be an integer",
        )

    raw_contracts = x.get("contracts")
    _require(isinstance(raw_contracts, list) and bool(raw_contracts), "x-transly.contracts must be a non-empty list")
    assert isinstance(raw_contracts, list)
    _require(all(isinstance(name, str) for name in raw_contracts), "x-transly.contracts entries must be strings")
    contracts = tuple(dict.fromkeys(raw_contracts))
    _require(len(contracts) == len(raw_contracts), "x-transly.contracts contains duplicates")
    for name in contracts:
        _require(name in raw_defs, f"contract {name!r} is not declared in {defs_key}")

    stage_paths: dict[str, tuple[tuple[str, ...], ...]] = {}
    raw_stage_paths = x.get("stage_paths", {})
    _require(isinstance(raw_stage_paths, dict), "x-transly.stage_paths must be an object")
    assert isinstance(raw_stage_paths, dict)
    for pipeline, paths in raw_stage_paths.items():
        _require(isinstance(pipeline, str) and bool(pipeline), "stage path pipelines must be strings")
        _require(isinstance(paths, list) and bool(paths), f"stage paths for {pipeline!r} must be a non-empty list")
        assert isinstance(paths, list)
        parsed_paths: list[tuple[str, ...]] = []
        for path in paths:
            _require(isinstance(path, list) and bool(path), f"stage path for {pipeline!r} must be a non-empty list")
            assert isinstance(path, list)
            _require(all(isinstance(stage, str) and bool(stage) for stage in path), "stage path entries must be strings")
            parsed_paths.append(tuple(path))
        _require(len(set(parsed_paths)) == len(parsed_paths), f"duplicate stage path for {pipeline!r}")
        stage_paths[pipeline] = tuple(parsed_paths)

    state_transitions: list[tuple[str, str]] = []
    raw_transitions = x.get("state_transitions", [])
    _require(isinstance(raw_transitions, list), "x-transly.state_transitions must be a list")
    assert isinstance(raw_transitions, list)
    for pair in raw_transitions:
        _require(isinstance(pair, list) and len(pair) == 2, "state transitions must be two-element lists")
        assert isinstance(pair, list)
        _require(all(isinstance(state, str) and bool(state) for state in pair), "state transition entries must be strings")
        allowed_states = raw_defs.get("JobState", {}).get("enum", [])
        _require(all(state in allowed_states for state in pair), "state transition contains unknown JobState")
        state_transitions.append((pair[0], pair[1]))
    _require(len(set(state_transitions)) == len(state_transitions), "x-transly.state_transitions contains duplicates")

    if "stage_traces" in x:
        _require(isinstance(x["stage_traces"], dict), "x-transly.stage_traces must be an object")

    raw_invariants = x.get("invariants", [])
    entries: list[object]
    if isinstance(raw_invariants, dict):
        entries = [
            {"contract": contract, "kind": kind}
            for contract, kind in raw_invariants.items()
        ]
    elif isinstance(raw_invariants, list):
        entries = list(raw_invariants)
    else:
        raise ContractSourceError("x-transly.invariants must be an object or a list")
    rules = tuple(
        sorted(
            (_parse_rule_entry(entry, contracts, x) for entry in entries),
            key=lambda rule: (rule.contract, rule.kind),
        )
    )
    _require(len(set(rules)) == len(rules), "x-transly.invariants contains duplicate rules")

    schema_id = schema.get("$id", SCHEMA_ID_FALLBACK)
    _require(isinstance(schema_id, str) and bool(schema_id), "schema.json $id must be a non-empty string")

    return ContractSource(
        schema=schema,
        defs_key=defs_key,
        defs={name: node for name, node in raw_defs.items() if isinstance(node, dict)},
        contracts=tuple(sorted(contracts)),
        rules=rules,
        stage_paths=dict(sorted(stage_paths.items())),
        state_transitions=tuple(sorted(state_transitions)),
        formats=formats,
        schema_id=schema_id,
    )


def load_source(contracts_dir: Path) -> ContractSource:
    schema_path = contracts_dir / "schema.json"
    try:
        raw = json.loads(schema_path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise ContractSourceError(f"missing authoritative schema: {schema_path}") from error
    except json.JSONDecodeError as error:
        raise ContractSourceError(f"invalid JSON in {schema_path}: {error}") from error
    return parse_source(raw)


def load_fixtures(contracts_dir: Path, source: ContractSource) -> tuple[Fixture, ...]:
    path = contracts_dir / "fixtures.json"
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise ContractSourceError(f"missing shared fixtures: {path}") from error
    except json.JSONDecodeError as error:
        raise ContractSourceError(f"invalid JSON in {path}: {error}") from error
    _require(isinstance(raw, dict), f"{path} must be a JSON object")
    assert isinstance(raw, dict)
    cases = raw.get("fixtures")
    _require(isinstance(cases, list) and bool(cases), f"{path} must contain a non-empty fixtures list")
    assert isinstance(cases, list)

    fixtures: list[Fixture] = []
    names: set[str] = set()
    for index, case in enumerate(cases):
        _require(isinstance(case, dict), f"fixture #{index} must be an object")
        assert isinstance(case, dict)
        unknown = set(case) - FIXTURE_KEYS
        _require(not unknown, f"fixture #{index} has unknown keys: {sorted(unknown)}")
        missing = FIXTURE_KEYS - set(case)
        _require(not missing, f"fixture #{index} is missing keys: {sorted(missing)}")
        name = case["name"]
        contract = case["type"]
        valid = case["valid"]
        _require(isinstance(name, str) and bool(name), f"fixture #{index} name must be a non-empty string")
        _require(name not in names, f"duplicate fixture name {name!r}")
        _require(isinstance(contract, str) and contract in source.contracts, f"fixture {name!r} uses unknown contract {contract!r}")
        _require(isinstance(valid, bool), f"fixture {name!r} valid must be a boolean")
        names.add(name)
        fixtures.append(Fixture(name=name, contract=contract, valid=valid, value=case["value"]))
    return tuple(fixtures)


def load_default_settings(contracts_dir: Path) -> object:
    path = contracts_dir / "default-settings.json"
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise ContractSourceError(f"missing default Settings: {path}") from error
    except json.JSONDecodeError as error:
        raise ContractSourceError(f"invalid JSON in {path}: {error}") from error
