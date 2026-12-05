"""Fixed Stage registry for the Python engine side.

Discovery is closed and build-time generated. `scripts/generate-pipeline-registry.py`
scans the capability-owned files in ``registrations/`` and writes
``registry_generated.py`` with plain module imports. Nothing here accepts a user
path, a plugin directory or a runtime string.

A route key is ``(pipeline, stage, input_subtype, output_format)``:

- ``pipeline`` and ``stage`` are the frozen core enums;
- ``input_subtype`` is the closed set of input kinds this build can produce
  (``text`` for a capture text block, ``cue`` for a subtitle document, ``page``
  for an image/comic/PDF page, ``audio`` for a granted media file, ``web`` for
  a pasted web link; a future capability adds its value together with its own
  registration);
- ``output_format`` is the core OutputFormat enum.

The same Stage may appear on several routes (for example ``segment`` for text
and, later, for cues); the whole key must be unique. The registry rejects an
unknown stage, a stage outside its pipeline's frozen paths, an unknown subtype
or format, a handler that its own registration module does not define, and a
duplicate key.

The dispatcher never invents a result for an unregistered route. It raises
``CapabilityUnavailable``, which the protocol worker maps to a classified
``ENGINE_NOT_READY`` error.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from types import ModuleType
from typing import Any

from transly_engine.generated.rules import STAGE_PATHS
from transly_engine.generated.schema_data import SCHEMA

__all__ = [
    "INPUT_SUBTYPES",
    "OUTPUT_FORMATS",
    "PIPELINES",
    "STAGES",
    "PipelineRegistry",
    "RegistryError",
    "Route",
    "load_builtin_registry",
]

PIPELINES = frozenset(STAGE_PATHS)
STAGES = frozenset(
    stage for paths in STAGE_PATHS.values() for path in paths for stage in path
)
OUTPUT_FORMATS = frozenset(SCHEMA["$defs"]["OutputFormat"]["enum"])
INPUT_SUBTYPES = frozenset({"text", "cue", "page", "audio", "web", "video"})

StageHandler = Callable[[Any], Mapping[str, Any]]


class RegistryError(ValueError):
    """A registration cannot be part of the fixed route table."""


@dataclass(frozen=True, slots=True)
class Route:
    """One capability-owned Stage route.

    ``handler`` is the actual function defined by the registration module. The
    registry re-checks that the module exposes it under the same name, so an
    import alias or a missing function is rejected instead of silently thinning
    the route table.
    """

    pipeline: str
    stage: str
    input_subtype: str
    output_format: str
    handler: StageHandler

    @property
    def key(self) -> tuple[str, str, str, str]:
        return (self.pipeline, self.stage, self.input_subtype, self.output_format)

    def describe(self) -> str:
        return "/".join(self.key)


class PipelineRegistry:
    """Validated, immutable set of delivered routes."""

    __slots__ = ("_routes",)

    def __init__(self, routes: Sequence[Route]) -> None:
        self._routes: tuple[Route, ...] = tuple(routes)

    @classmethod
    def from_modules(cls, modules: Sequence[ModuleType]) -> "PipelineRegistry":
        routes: list[Route] = []
        seen: dict[tuple[str, str, str, str], str] = {}
        for module in modules:
            name = getattr(module, "__name__", repr(module))
            declared = getattr(module, "ROUTES", None)
            if declared is None:
                raise RegistryError(f"registration {name} has no ROUTES")
            try:
                entries = tuple(declared)
            except TypeError as error:
                raise RegistryError(f"registration {name} ROUTES is not iterable") from error
            if not entries:
                raise RegistryError(f"registration {name} declares no routes")
            for route in entries:
                if not isinstance(route, Route):
                    raise RegistryError(f"registration {name} contains a non-Route entry")
                _validate_route(route, name, module)
                previous = seen.get(route.key)
                if previous is not None:
                    raise RegistryError(
                        f"duplicate route {route.describe()} in {previous} and {name}"
                    )
                seen[route.key] = name
                routes.append(route)
        if not routes:
            raise RegistryError("no pipeline routes are registered")
        return cls(routes)

    def routes(self) -> tuple[Route, ...]:
        return self._routes

    def resolve(
        self,
        *,
        pipeline: str | None,
        stage: str,
        input_subtype: str | None,
        output_format: str | None,
    ) -> Route | None:
        """Return the single route for a key, or ``None`` when it is not delivered."""

        if stage not in STAGES or input_subtype not in INPUT_SUBTYPES:
            return None
        if output_format not in OUTPUT_FORMATS:
            return None
        if pipeline is not None and pipeline not in PIPELINES:
            return None
        matches = [
            route
            for route in self._routes
            if route.stage == stage
            and route.input_subtype == input_subtype
            and route.output_format == output_format
            and (pipeline is None or route.pipeline == pipeline)
        ]
        if len(matches) != 1:
            # More than one route means the caller's key is ambiguous (for
            # example an input ref that cannot name its pipeline). Refusing is
            # the safe answer: a wrong capability must not answer for another.
            return None
        return matches[0]


def _validate_route(route: Route, module_name: str, module: ModuleType) -> None:
    if not isinstance(route, Route):
        raise RegistryError(f"registration {module_name} contains a non-Route entry")
    for field, value in (
        ("pipeline", route.pipeline),
        ("stage", route.stage),
        ("input_subtype", route.input_subtype),
        ("output_format", route.output_format),
    ):
        if not isinstance(value, str) or not value:
            raise RegistryError(f"{module_name}: {field} must be a non-empty string")
        if value != value.strip() or "/" in value:
            raise RegistryError(f"{module_name}: {field} {value!r} is not a fixed key")
    if route.pipeline not in PIPELINES:
        raise RegistryError(f"{module_name}: unknown pipeline {route.pipeline!r}")
    if route.stage not in STAGES:
        raise RegistryError(f"{module_name}: unknown stage {route.stage!r}")
    allowed = STAGE_PATHS[route.pipeline]
    if not any(route.stage in path for path in allowed):
        raise RegistryError(
            f"{module_name}: stage {route.stage!r} is not in pipeline {route.pipeline!r}"
        )
    if route.input_subtype not in INPUT_SUBTYPES:
        raise RegistryError(
            f"{module_name}: unknown input subtype {route.input_subtype!r}"
        )
    if route.output_format not in OUTPUT_FORMATS:
        raise RegistryError(f"{module_name}: unknown output format {route.output_format!r}")
    handler = route.handler
    if not callable(handler):
        raise RegistryError(f"{module_name}: handler for {route.describe()} is not callable")
    name = getattr(handler, "__name__", None)
    if not isinstance(name, str) or not name:
        raise RegistryError(f"{module_name}: handler for {route.describe()} has no name")
    actual = getattr(module, name, None)
    if actual is not handler:
        raise RegistryError(
            f"{module_name}: handler {name!r} for {route.describe()} is not defined by its "
            "registration module"
        )


def load_builtin_registry() -> PipelineRegistry:
    """Build the registry from the generated fixed module list."""

    from . import registry_generated

    return PipelineRegistry.from_modules(registry_generated.REGISTRATIONS)
