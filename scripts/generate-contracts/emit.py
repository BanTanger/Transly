"""Render Python and TypeScript artifacts from the authoritative contract schema."""

from __future__ import annotations

import json
from typing import Mapping, Sequence

from canonical import NOTICE, canonical_json, compact_json
from contract_source import ContractSource, ContractSourceError, Fixture, Rule

PYTHON_DIR = "engine/transly_engine/generated"
TYPESCRIPT_DIR = "frontend/src/generated"
TYPESCRIPT_TESTS_DIR = "frontend/tests/contracts"

_IDENTIFIER_START = tuple("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_")
_IDENTIFIER_REST = _IDENTIFIER_START + tuple("0123456789")


def render(
    source: ContractSource,
    fixtures: Sequence[Fixture],
    default_settings: object,
) -> dict[str, str]:
    """Return every generated file keyed by repo-relative path."""
    if "Settings" not in source.defs:
        raise ContractSourceError("default-settings.json requires a Settings named type")
    return {
        f"{PYTHON_DIR}/__init__.py": _python_init(),
        f"{PYTHON_DIR}/schema_data.py": _python_schema_data(source),
        f"{PYTHON_DIR}/rules.py": _python_rules(source),
        f"{PYTHON_DIR}/validators.py": _python_validators(),
        f"{PYTHON_DIR}/py.typed": "",
        f"{TYPESCRIPT_DIR}/schema.ts": _typescript_schema(source),
        f"{TYPESCRIPT_DIR}/types.ts": _typescript_types(source),
        f"{TYPESCRIPT_DIR}/rules.ts": _typescript_rules(source),
        f"{TYPESCRIPT_DIR}/validators.ts": _typescript_validators(source),
        f"{TYPESCRIPT_DIR}/index.ts": _typescript_index(),
        f"{TYPESCRIPT_TESTS_DIR}/fixtures.generated.ts": _typescript_fixtures(fixtures),
        f"{TYPESCRIPT_TESTS_DIR}/default-settings.generated.ts": _typescript_default_settings(default_settings),
    }


def _py_str(value: str) -> str:
    return json.dumps(value, ensure_ascii=True)


def _py_tuple(values: Sequence[str]) -> str:
    if not values:
        return "()"
    if len(values) == 1:
        return f"({_py_str(values[0])},)"
    return "(" + ", ".join(_py_str(value) for value in values) + ")"


def _python_init() -> str:
    return f'''"""{NOTICE}

Regenerate with ``python3 scripts/generate-contracts/generate.py``.
"""

from .schema_data import CONTRACT_NAMES, DEFS_KEY, SCHEMA, SCHEMA_ID
from .validators import ContractViolation, is_valid, validate

__all__ = [
    "CONTRACT_NAMES",
    "DEFS_KEY",
    "SCHEMA",
    "SCHEMA_ID",
    "ContractViolation",
    "is_valid",
    "validate",
]
'''


def _python_schema_data(source: ContractSource) -> str:
    names = ",\n    ".join(_py_str(name) for name in source.contracts)
    return f'''"""{NOTICE}"""

import json

_SCHEMA_JSON = {_py_str(compact_json(source.schema))}

SCHEMA = json.loads(_SCHEMA_JSON)
DEFS_KEY = {_py_str(source.defs_key)}
SCHEMA_ID = {_py_str(source.schema_id)}
CONTRACT_NAMES = (
    {names},
)
'''


def _python_rules(source: ContractSource) -> str:
    stage_lines: list[str] = []
    for pipeline, paths in source.stage_paths.items():
        path_lines = "".join(f"        {_py_tuple(path)},\n" for path in paths)
        stage_lines.append(f"    {_py_str(pipeline)}: (\n{path_lines}    ),\n")
    stage_block = "".join(stage_lines) or ""
    transitions = "".join(f"    ({_py_str(pair[0])}, {_py_str(pair[1])}),\n" for pair in source.state_transitions)

    dispatch: list[str] = []
    for rule in source.rules:
        dispatch.append(_python_rule_dispatch(rule))

    return f'''"""{NOTICE}

Declarative cross-field rules extracted from ``x-transly``. JSON Schema carries
everything else (enums, ranges, object shape, error-domain conditionals).
"""

from __future__ import annotations

STAGE_PATHS: dict[str, tuple[tuple[str, ...], ...]] = {{
{stage_block}}}
STATE_TRANSITIONS: tuple[tuple[str, str], ...] = (
{transitions})


def stage_path_violation(pipeline: object, stages: object) -> str | None:
    if not isinstance(pipeline, str):
        return "stage path requires a pipeline"
    if not isinstance(stages, (list, tuple)) or not all(isinstance(stage, str) for stage in stages):
        return "stage path requires string stages"
    allowed = STAGE_PATHS.get(pipeline)
    if allowed is None:
        return f"unknown pipeline {{pipeline!r}}"
    if tuple(stages) not in allowed:
        return f"invalid stage path for {{pipeline}}"
    return None


def state_transition_violation(source_state: object, target_state: object) -> str | None:
    if not isinstance(source_state, str) or not isinstance(target_state, str):
        return "state transition requires string states"
    if (source_state, target_state) not in STATE_TRANSITIONS:
        return f"illegal transition {{source_state}} -> {{target_state}}"
    return None


def _segment_identity_violations(segments: object) -> list[str]:
    if not isinstance(segments, list) or not segments:
        return ["missing or duplicate segment ID"]
    shape = None
    identifiers: list[object] = []
    ranges: list[tuple[int, int]] = []
    for item in segments:
        if not isinstance(item, dict):
            return ["segment entries must be objects"]
        has_id = "segment_id" in item
        has_locator = "origin_locator" in item
        if has_id == has_locator:
            return ["segment entries need one stable identifier"]
        current = "segment_id" if has_id else "origin_locator"
        if shape is None:
            shape = current
        elif shape != current:
            return ["segment entries mix identifier shapes"]
        if current == "origin_locator":
            start, end = item.get("source_start"), item.get("source_end")
            if (not isinstance(start, int) or isinstance(start, bool)
                    or not isinstance(end, int) or isinstance(end, bool)
                    or start < 0 or end <= start):
                return ["segment range is invalid"]
            ranges.append((start, end))
        identifiers.append(item[current])
    if any(not isinstance(identifier, str) or not identifier for identifier in identifiers):
        return ["missing or duplicate segment ID"]
    if len(set(identifiers)) != len(identifiers):
        return ["missing or duplicate segment ID"]
    ranges.sort()
    if any(right[0] < left[1] for left, right in zip(ranges, ranges[1:])):
        return ["segment ranges overlap"]
    return []


def _segment_range_violations(source_text: object, segments: object) -> list[str]:
    if not isinstance(source_text, str) or not isinstance(segments, list):
        return ["segment stage requires source text and candidates"]
    total = len(source_text)
    errors: list[str] = []
    for item in segments:
        if not isinstance(item, dict):
            errors.append("segment entries must be objects")
            continue
        start, end = item.get("source_start"), item.get("source_end")
        if (not isinstance(start, int) or isinstance(start, bool)
                or not isinstance(end, int) or isinstance(end, bool)
                or start < 0 or end <= start or end > total):
            errors.append("segment range is outside the source text")
    return errors


def unit_id_violations(value: object) -> list[str]:
    errors: list[str] = []
    if isinstance(value, list):
        for item in value:
            errors.extend(unit_id_violations(item))
    elif isinstance(value, dict):
        segments = value.get("segments")
        if isinstance(segments, list):
            errors.extend(_segment_identity_violations(segments))
        request, result = value.get("request"), value.get("result")
        if isinstance(request, dict) and isinstance(result, dict):
            for field in ("schema_version", "request_id", "job_id", "generation", "unit_key", "stage"):
                if request.get(field) != result.get(field):
                    errors.append("unit envelope mismatch: " + field)
            requested, produced = request.get("payload"), result.get("result")
            if isinstance(requested, dict) and isinstance(produced, dict):
                stage = request.get("stage")
                if stage == "translate":
                    requested_ids = [item.get("segment_id") for item in requested.get("segments", []) if isinstance(item, dict)]
                    produced_ids = [item.get("segment_id") for item in produced.get("segments", []) if isinstance(item, dict)]
                    if set(requested_ids) != set(produced_ids):
                        errors.append("missing or foreign segment ID")
                elif stage == "segment":
                    errors.extend(_segment_range_violations(requested.get("source_text"), produced.get("segments")))
        inner = value.get("result")
        if value.get("kind") == "response" and isinstance(inner, dict) and inner.get("type") == "unit_result":
            if value.get("request_id") != inner.get("request_id"):
                errors.append("outer and unit request IDs differ")
        for child in value.values():
            errors.extend(unit_id_violations(child))
    return errors


def stage_trace_violation(value: object) -> str | None:
    if not isinstance(value, dict):
        return "stage trace must be an object"
    stages = value.get("stages")
    if not isinstance(stages, list) or len(stages) < 2 or stages[-1] != "cleanup":
        return "stage trace must end with cleanup"
    body = tuple(stages[:-1])
    allowed = STAGE_PATHS.get(value.get("pipeline"), ())
    return None if any(tuple(path[:len(body)]) == body for path in allowed) else "invalid stage trace"


def invariant_violations(contract: str, value: object) -> tuple[str, ...]:
    violations: list[str] = []
{''.join(dispatch)}    return tuple(violations)
'''


def _python_rule_dispatch(rule: Rule) -> str:
    if rule.kind == "stage_trace":
        return f'    if contract == {_py_str(rule.contract)}:\n        message = stage_trace_violation(value)\n        if message is not None:\n            violations.append(message)\n'
    if rule.kind == "stage_path":
        return (
            f'    if contract == {_py_str(rule.contract)} and isinstance(value, dict):\n'
            f'        message = stage_path_violation(value.get("pipeline"), value.get("stages"))\n'
            f"        if message is not None:\n"
            f"            violations.append(message)\n"
        )
    if rule.kind == "state_transition":
        return (
            f'    if contract == {_py_str(rule.contract)} and isinstance(value, dict):\n'
            f'        message = state_transition_violation(value.get("from"), value.get("to"))\n'
            f"        if message is not None:\n"
            f"            violations.append(message)\n"
        )
    if rule.kind == "unit_ids":
        return f'    if contract == {_py_str(rule.contract)}:\n        violations.extend(unit_id_violations(value))\n'
    raise ContractSourceError(f"unsupported rule kind {rule.kind!r}")


def _python_validators() -> str:
    return f'''"""{NOTICE}

Runtime validators built from the generated schema. JSON Schema covers enums,
extra-field rejection, ranges and error-domain conditionals; ``rules`` covers the
stage-path, state-transition and unit-uniqueness tables.
"""

from __future__ import annotations

import math
import re
from datetime import datetime
from functools import lru_cache
from typing import Any

from jsonschema import Draft202012Validator, FormatChecker, ValidationError, validators

from . import rules
from .schema_data import CONTRACT_NAMES, DEFS_KEY, SCHEMA

_RFC3339 = re.compile(
    r"^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}T[0-9]{{2}}:[0-9]{{2}}:[0-9]{{2}}(\\.[0-9]+)?(Z|[+-][0-9]{{2}}:[0-9]{{2}})$"
)
_INTEGER_FORMATS = {{
    "uint8": (0, 255),
    "uint16": (0, 65535),
    "uint32": (0, 4294967295),
    "uint64": (0, 9007199254740991),
    "uint": (0, 9007199254740991),
    "int8": (-128, 127),
    "int16": (-32768, 32767),
    "int32": (-2147483648, 2147483647),
    "int64": (-9007199254740991, 9007199254740991),
    "int": (-9007199254740991, 9007199254740991),
}}
_FORMAT_CHECKER = FormatChecker()


def _integer_format(minimum: int, maximum: int):
    def _check(value: object) -> bool:
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return True
        return math.isfinite(value) and int(value) == value and minimum <= value <= maximum

    return _check


for _name, (_minimum, _maximum) in _INTEGER_FORMATS.items():
    _FORMAT_CHECKER.checks(_name)(_integer_format(_minimum, _maximum))


@_FORMAT_CHECKER.checks("float")
@_FORMAT_CHECKER.checks("double")
def _is_finite_number(value: object) -> bool:
    return not isinstance(value, (int, float)) or isinstance(value, bool) or math.isfinite(value)


@_FORMAT_CHECKER.checks("date-time")
def _is_date_time(value: object) -> bool:
    if not isinstance(value, str):
        return True
    if _RFC3339.match(value) is None:
        return False
    try:
        datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return False
    return True


class ContractViolation(ValueError):
    """Raised when a value fails the generated contract."""

    def __init__(self, contract: str, errors: tuple[str, ...]) -> None:
        self.contract = contract
        self.errors = errors
        super().__init__(f"{{contract}} contract violation: " + "; ".join(errors))


def _utf8_budget(validator, limit: int, value: object, schema):
    if isinstance(value, str) and len(value.encode("utf-8")) > limit:
        yield ValidationError("UTF-8 byte budget exceeded")


_BoundaryValidator = validators.extend(Draft202012Validator, {{"maxUtf8Bytes": _utf8_budget}})


@lru_cache(maxsize=None)
def _validator(contract: str) -> Any:
    if contract not in CONTRACT_NAMES:
        raise ValueError(f"unknown contract {{contract!r}}")
    root = _BoundaryValidator(SCHEMA, format_checker=_FORMAT_CHECKER)
    return root.evolve(schema={{"$ref": f"#/{{DEFS_KEY}}/{{contract}}"}})


def _messages(contract: str, value: object) -> tuple[str, ...]:
    validator = _validator(contract)
    schema_errors = []
    for error in validator.iter_errors(value):
        path = "/".join(str(part) for part in error.absolute_path) or "<root>"
        schema_errors.append(f"{{path}}: {{error.message}}")
    if schema_errors:
        return tuple(sorted(set(schema_errors)))
    messages = sorted(set(schema_errors))
    messages.extend(rules.invariant_violations(contract, value))
    return tuple(messages)


def validate(contract: str, value: object) -> None:
    """Raise :class:`ContractViolation` unless ``value`` matches ``contract``."""
    messages = _messages(contract, value)
    if messages:
        raise ContractViolation(contract, messages)


def is_valid(contract: str, value: object) -> bool:
    """Return whether ``value`` matches ``contract``."""
    return not _messages(contract, value)
'''


def _ts_literal(value: object) -> str:
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, (int, float)):
        return json.dumps(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    raise ContractSourceError(f"unsupported enum/const literal {value!r}")


def _is_ts_identifier(value: str) -> bool:
    return bool(value) and value[0] in _IDENTIFIER_START and all(char in _IDENTIFIER_REST for char in value[1:])


def _ts_property_key(key: str) -> str:
    return key if _is_ts_identifier(key) else json.dumps(key, ensure_ascii=False)


def _wrap_array_element(text: str) -> str:
    return f"({text})" if " | " in text or " & " in text else text


def _wrap_intersection(text: str) -> str:
    return f"({text})" if " | " in text else text


def _ts_ref_name(node: Mapping[str, object], defs_key: str, defs: Mapping[str, object]) -> str:
    ref = node["$ref"]
    prefix = f"#/{defs_key}/"
    if not isinstance(ref, str) or not ref.startswith(prefix) or "/" in ref[len(prefix):]:
        raise ContractSourceError(f"unsupported $ref {ref!r}; expected {prefix}<Name>")
    name = ref[len(prefix):]
    if name not in defs:
        raise ContractSourceError(f"$ref {ref!r} points at an unknown named type")
    return name


def _union(parts: Sequence[str]) -> str:
    deduped: list[str] = []
    for part in parts:
        if part not in deduped:
            deduped.append(part)
    return " | ".join(deduped) if deduped else "never"


def _ts_object(node: Mapping[str, object], defs_key: str, defs: Mapping[str, object]) -> str:
    raw_properties = node.get("properties", {})
    if not isinstance(raw_properties, dict):
        raise ContractSourceError("object properties must be an object")
    raw_required = node.get("required", [])
    if not isinstance(raw_required, list) or not all(isinstance(item, str) for item in raw_required):
        raise ContractSourceError("object required must be a list of strings")
    required = set(raw_required)
    fields = []
    for key in sorted(raw_properties):
        child = raw_properties[key]
        if not isinstance(child, dict):
            raise ContractSourceError(f"property {key!r} must be a schema object")
        marker = "" if key in required else "?"
        fields.append(f"{_ts_property_key(key)}{marker}: {_ts_type(child, defs_key, defs)}")
    body = f"{{ {'; '.join(fields)} }}" if fields else "Record<string, never>"

    additional = node.get("additionalProperties", True)
    if additional is False:
        return body
    if additional is True:
        extra = "Record<string, unknown>"
    elif isinstance(additional, dict):
        extra = f"Record<string, {_ts_type(additional, defs_key, defs)}>"
    else:
        raise ContractSourceError("additionalProperties must be a boolean or schema object")
    return extra if not fields else f"({body} & {extra})"


def _ts_single(node: Mapping[str, object], type_name: object, defs_key: str, defs: Mapping[str, object]) -> str:
    if type_name == "object":
        return _ts_object(node, defs_key, defs)
    if type_name == "array":
        prefix_items = node.get("prefixItems")
        items = node.get("items")
        if isinstance(prefix_items, list):
            elements = []
            for item in prefix_items:
                if not isinstance(item, dict):
                    raise ContractSourceError("prefixItems entries must be schema objects")
                elements.append(_ts_type(item, defs_key, defs))
            if isinstance(items, dict):
                elements.append(f"...{_wrap_array_element(_ts_type(items, defs_key, defs))}[]")
            return f"[{', '.join(elements)}]"
        if isinstance(items, dict):
            return f"{_wrap_array_element(_ts_type(items, defs_key, defs))}[]"
        if items is False:
            return "never[]"
        return "unknown[]"
    if type_name == "string":
        return "string"
    if type_name in ("integer", "number"):
        return "number"
    if type_name == "boolean":
        return "boolean"
    if type_name == "null":
        return "null"
    raise ContractSourceError(f"unsupported JSON Schema type {type_name!r}")


def _ts_type(node: Mapping[str, object], defs_key: str, defs: Mapping[str, object]) -> str:
    if "$ref" in node:
        return _ts_ref_name(node, defs_key, defs)
    if "const" in node:
        return _ts_literal(node["const"])
    if "enum" in node:
        raw_enum = node["enum"]
        if not isinstance(raw_enum, list) or not raw_enum:
            raise ContractSourceError("enum must be a non-empty list")
        return _union([_ts_literal(item) for item in raw_enum])

    parts: list[str] = []
    raw_type = node.get("type")
    if isinstance(raw_type, str):
        parts.append(_ts_single(node, raw_type, defs_key, defs))
    elif isinstance(raw_type, list):
        parts.append(_union([_ts_single(node, item, defs_key, defs) for item in raw_type]))
    elif raw_type is not None:
        raise ContractSourceError("type must be a string or list of strings")
    elif "properties" in node or "additionalProperties" in node:
        parts.append(_ts_object(node, defs_key, defs))

    for key in ("oneOf", "anyOf"):
        raw = node.get(key)
        if raw is None:
            continue
        if not isinstance(raw, list) or not raw:
            raise ContractSourceError(f"{key} must be a non-empty list")
        members = []
        for item in raw:
            if not isinstance(item, dict):
                raise ContractSourceError(f"{key} entries must be schema objects")
            members.append(_ts_type(item, defs_key, defs))
        parts.append(_union(members))

    raw_all_of = node.get("allOf")
    if raw_all_of is not None:
        if not isinstance(raw_all_of, list) or not raw_all_of:
            raise ContractSourceError("allOf must be a non-empty list")
        members = []
        for item in raw_all_of:
            if not isinstance(item, dict):
                raise ContractSourceError("allOf entries must be schema objects")
            member = _ts_type(item, defs_key, defs)
            if member != "unknown":
                members.append(_wrap_intersection(member))
        if members:
            parts.append(" & ".join(members))

    concrete = [part for part in parts if part != "unknown"]
    if not concrete:
        return "unknown"
    return concrete[0] if len(concrete) == 1 else " & ".join(_wrap_intersection(part) for part in concrete)


def _typescript_schema(source: ContractSource) -> str:
    schema_text = canonical_json(source.schema).rstrip("\n")
    indented = "\n".join(f"  {line}" for line in schema_text.splitlines())
    return f'''// {NOTICE}

import type {{ AnySchemaObject }} from "ajv";

export const schemaId = {json.dumps(source.schema_id)};
export const defsKey = {json.dumps(source.defs_key)};
export const contractsSchema: AnySchemaObject = {indented};
'''


def _typescript_types(source: ContractSource) -> str:
    aliases: list[str] = []
    for name in sorted(source.defs):
        aliases.append(f"export type {name} = {_ts_type(source.defs[name], source.defs_key, source.defs)};")
    contract_fields = "\n".join(f"  {name}: {name};" for name in source.contracts)
    return f'''// {NOTICE}

{chr(10).join(aliases)}


export interface ContractValues {{
{contract_fields}
}}
'''


def _typescript_rules(source: ContractSource) -> str:
    stage_lines: list[str] = []
    for pipeline, paths in source.stage_paths.items():
        rendered_paths = ", ".join(
            "[" + ", ".join(json.dumps(stage) for stage in path) + "]"
            for path in paths
        )
        stage_lines.append(f"  {json.dumps(pipeline)}: [{rendered_paths}],")
    transitions = "\n".join(
        f"  [{json.dumps(pair[0])}, {json.dumps(pair[1])}],"
        for pair in source.state_transitions
    )
    dispatch: list[str] = []
    for rule in source.rules:
        dispatch.append(_typescript_rule_dispatch(rule))

    return f'''// {NOTICE}

export const stagePaths: Readonly<Record<string, readonly (readonly string[])[]>> = {{
{chr(10).join(stage_lines)}
}};

export const stateTransitions: readonly (readonly [string, string])[] = [
{transitions}
];

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {{
  return typeof value === "object" && value !== null && !Array.isArray(value);
}}

export function stagePathViolation(pipeline: unknown, stages: unknown): string | null {{
  if (typeof pipeline !== "string") return "stage path requires a pipeline";
  if (!Array.isArray(stages) || !stages.every((stage): stage is string => typeof stage === "string")) {{
    return "stage path requires string stages";
  }}
  const allowed = stagePaths[pipeline];
  if (allowed === undefined) return `unknown pipeline ${{pipeline}}`;
  const candidate = JSON.stringify(stages);
  if (!allowed.some((path) => JSON.stringify(path) === candidate)) {{
    return `invalid stage path for ${{pipeline}}`;
  }}
  return null;
}}

export function stateTransitionViolation(sourceState: unknown, targetState: unknown): string | null {{
  if (typeof sourceState !== "string" || typeof targetState !== "string") {{
    return "state transition requires string states";
  }}
  if (!stateTransitions.some(([from, to]) => from === sourceState && to === targetState)) {{
    return `illegal transition ${{sourceState}} -> ${{targetState}}`;
  }}
  return null;
}}

function segmentIdentityViolations(segments: unknown): string[] {{
  if (!Array.isArray(segments) || segments.length === 0) return ["missing or duplicate segment ID"];
  let shape: string | null = null;
  const identifiers: unknown[] = [];
  const ranges: [number, number][] = [];
  for (const item of segments) {{
    if (!isRecord(item)) return ["segment entries must be objects"];
    const hasId = "segment_id" in item;
    const hasLocator = "origin_locator" in item;
    if (hasId === hasLocator) return ["segment entries need one stable identifier"];
    const current = hasId ? "segment_id" : "origin_locator";
    if (shape === null) shape = current;
    else if (shape !== current) return ["segment entries mix identifier shapes"];
    if (current === "origin_locator") {{
      const start = item["source_start"], end = item["source_end"];
      if (typeof start !== "number" || typeof end !== "number"
          || !Number.isInteger(start) || !Number.isInteger(end)
          || start < 0 || end <= start) return ["segment range is invalid"];
      ranges.push([start, end]);
    }}
    identifiers.push(item[current]);
  }}
  if (identifiers.some((identifier) => typeof identifier !== "string" || identifier.length === 0)) {{
    return ["missing or duplicate segment ID"];
  }}
  if (new Set(identifiers).size !== identifiers.length) return ["missing or duplicate segment ID"];
  ranges.sort((left, right) => left[0] - right[0]);
  let previousEnd = -1;
  for (const [start, end] of ranges) {{
    if (start < previousEnd) return ["segment ranges overlap"];
    previousEnd = end;
  }}
  return [];
}}

function segmentRangeViolations(sourceText: unknown, segments: unknown): string[] {{
  if (typeof sourceText !== "string" || !Array.isArray(segments)) {{
    return ["segment stage requires source text and candidates"];
  }}
  const total = Array.from(sourceText).length;
  const errors: string[] = [];
  for (const item of segments) {{
    if (!isRecord(item)) {{
      errors.push("segment entries must be objects");
      continue;
    }}
    const start = item["source_start"], end = item["source_end"];
    if (typeof start !== "number" || typeof end !== "number"
        || !Number.isInteger(start) || !Number.isInteger(end)
        || start < 0 || end <= start || end > total) {{
      errors.push("segment range is outside the source text");
    }}
  }}
  return errors;
}}

function unitIdViolations(value: unknown): string[] {{
  if (Array.isArray(value)) return value.flatMap(unitIdViolations);
  if (!isRecord(value)) return [];
  const errors: string[] = [];
  const segments = value["segments"];
  if (Array.isArray(segments)) {{
    errors.push(...segmentIdentityViolations(segments));
  }}
  const request = value["request"], result = value["result"];
  if (isRecord(request) && isRecord(result)) {{
    for (const field of ["schema_version", "request_id", "job_id", "generation", "unit_key", "stage"]) {{
      if (request[field] !== result[field]) errors.push("unit envelope mismatch: " + field);
    }}
    const requested = request["payload"], produced = result["result"];
    if (isRecord(requested) && isRecord(produced)) {{
      const stage = request["stage"];
      if (stage === "translate") {{
        const left = requested["segments"], right = produced["segments"];
        const wanted = new Set(Array.isArray(left) ? left.filter(isRecord).map((item) => item["segment_id"]) : []);
        const actual = new Set(Array.isArray(right) ? right.filter(isRecord).map((item) => item["segment_id"]) : []);
        if (wanted.size !== actual.size || [...wanted].some((id) => !actual.has(id))) errors.push("missing or foreign segment ID");
      }} else if (stage === "segment") {{
        errors.push(...segmentRangeViolations(requested["source_text"], produced["segments"]));
      }}
    }}
  }}
  const inner = value["result"];
  if (value["kind"] === "response" && isRecord(inner) && inner["type"] === "unit_result"
      && value["request_id"] !== inner["request_id"]) errors.push("outer and unit request IDs differ");
  return errors.concat(Object.values(value).flatMap(unitIdViolations));
}}

export function invariantViolations(contract: string, value: unknown): readonly string[] {{
  const violations: string[] = [];
{''.join(dispatch)}  return violations;
}}
'''


def _typescript_rule_dispatch(rule: Rule) -> str:
    contract = json.dumps(rule.contract)
    if rule.kind == "stage_path":
        return (
            f"  if (contract === {contract} && isRecord(value)) {{\n"
            f'    const message = stagePathViolation(value["pipeline"], value["stages"]);\n'
            f"    if (message !== null) violations.push(message);\n"
            f"  }}\n"
        )
    if rule.kind == "state_transition":
        return (
            f"  if (contract === {contract} && isRecord(value)) {{\n"
            f'    const message = stateTransitionViolation(value["from"], value["to"]);\n'
            f"    if (message !== null) violations.push(message);\n"
            f"  }}\n"
        )
    if rule.kind == "stage_trace":
        return (
            f'  if (contract === {contract} && isRecord(value)) {{\n'
            '    const stages = value["stages"], pipeline = value["pipeline"];\n'
            '    const body = Array.isArray(stages) ? stages.slice(0, -1) : [];\n'
            '    if (!Array.isArray(stages) || stages.length < 2 || stages[stages.length - 1] !== "cleanup"\n'
            '        || typeof pipeline !== "string" || !(stagePaths[pipeline] ?? []).some((path) => JSON.stringify(path.slice(0, body.length)) === JSON.stringify(body))) violations.push("invalid stage trace");\n'
            '  }\n'
        )
    if rule.kind == "unit_ids":
        return f'  if (contract === {contract}) violations.push(...unitIdViolations(value));\n'
    raise ContractSourceError(f"unsupported rule kind {rule.kind!r}")


def _typescript_validators(source: ContractSource) -> str:
    guard_fields = "\n".join(
        f'  {json.dumps(name)}: (value): value is ContractValues[{json.dumps(name)}] => '
        f'validateContract({json.dumps(name)}, value).valid,'
        for name in source.contracts
    )
    contract_union = " | ".join(json.dumps(name) for name in source.contracts)
    contract_list = ", ".join(json.dumps(name) for name in source.contracts)
    return f'''// {NOTICE}

import Ajv2020, {{ type ValidateFunction }} from "ajv/dist/2020";
import addFormats from "ajv-formats";

import {{ invariantViolations }} from "./rules";
import {{ contractsSchema, defsKey, schemaId }} from "./schema";
import type {{ ContractValues }} from "./types";

export type ContractName = {contract_union};

export const contractNames: readonly ContractName[] = [{contract_list}];

export function isContractName(value: string): value is ContractName {{
  return contractNames.some((name) => name === value);
}}

export interface ContractError {{
  readonly keyword: string;
  readonly instancePath: string;
  readonly message: string;
}}

export interface ValidationResult {{
  readonly valid: boolean;
  readonly errors: readonly ContractError[];
}}

const ajv = new Ajv2020({{ allErrors: true, strict: true, strictSchema: false }});
addFormats(ajv);
ajv.addKeyword({{
  keyword: "maxUtf8Bytes", type: "string", schemaType: "number",
  validate: (limit: number, value: string) => new TextEncoder().encode(value).byteLength <= limit,
}});

const integerFormats: Readonly<Record<string, readonly [number, number]>> = {{
  uint8: [0, 255],
  uint16: [0, 65535],
  uint32: [0, 4294967295],
  uint64: [0, Number.MAX_SAFE_INTEGER],
  uint: [0, Number.MAX_SAFE_INTEGER],
  int8: [-128, 127],
  int16: [-32768, 32767],
  int32: [-2147483648, 2147483647],
  int64: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER],
  int: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER],
}};

for (const [name, [minimum, maximum]] of Object.entries(integerFormats)) {{
  ajv.addFormat(name, {{
    type: "number",
    validate: (value: number) => Number.isInteger(value) && value >= minimum && value <= maximum,
  }});
}}

for (const name of ["float", "double"]) {{
  ajv.addFormat(name, {{ type: "number", validate: (value: number) => Number.isFinite(value) }});
}}

ajv.addSchema(contractsSchema, schemaId);

const validators = new Map<ContractName, ValidateFunction>();

function validatorFor(name: ContractName): ValidateFunction {{
  const cached = validators.get(name);
  if (cached !== undefined) return cached;
  const compiled = ajv.compile({{ $ref: `${{schemaId}}#/${{defsKey}}/${{name}}` }});
  validators.set(name, compiled);
  return compiled;
}}

export function validateContract(name: ContractName, value: unknown): ValidationResult {{
  const validator = validatorFor(name);
  const errors: ContractError[] = [];
  if (!validator(value)) {{
    for (const error of validator.errors ?? []) {{
      errors.push({{
        keyword: error.keyword,
        instancePath: error.instancePath,
        message: error.message ?? "",
      }});
    }}
  }}
  for (const message of invariantViolations(name, value)) {{
    errors.push({{ keyword: "x-transly-invariant", instancePath: "", message }});
  }}
  return {{ valid: errors.length === 0, errors }};
}}

export const contractGuards: {{
  readonly [K in ContractName]: (value: unknown) => value is ContractValues[K];
}} = {{
{guard_fields}
}};
'''


def _typescript_index() -> str:
    return f'''// {NOTICE}

export * from "./rules";
export * from "./schema";
export * from "./types";
export * from "./validators";
'''


def _typescript_fixtures(fixtures: Sequence[Fixture]) -> str:
    entries = []
    for fixture in fixtures:
        value = json.dumps(fixture.value, ensure_ascii=False, indent=2)
        indented = "\n".join(f"      {line}" for line in value.splitlines())
        entries.append(
            "  {\n"
            f"    name: {json.dumps(fixture.name)},\n"
            f"    type: {json.dumps(fixture.contract)},\n"
            f"    valid: {'true' if fixture.valid else 'false'},\n"
            f"    value: {indented},\n"
            "  },"
        )
    body = "\n".join(entries)
    return f'''// {NOTICE}

export interface ContractFixture {{
  readonly name: string;
  readonly type: string;
  readonly valid: boolean;
  readonly value: unknown;
}}

export const fixtures: readonly ContractFixture[] = [
{body}
];
'''


def _typescript_default_settings(default_settings: object) -> str:
    value = json.dumps(default_settings, ensure_ascii=False, indent=2)
    indented = "\n".join(f"  {line}" for line in value.splitlines())
    return f'''// {NOTICE}

import type {{ Settings }} from "../../src/generated/types";

export const defaultSettings = {indented} as const satisfies Settings;
'''
