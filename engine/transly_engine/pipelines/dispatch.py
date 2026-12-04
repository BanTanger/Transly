"""Real dispatcher for the delivered pipeline routes.

`protocol.dispatch.resolve_default_dispatcher()` imports this module lazily and
calls `build_dispatcher()`. The dispatcher resolves the frozen route key from a
`DispatchContext` and calls the actual handler that its registration module
declares. An unregistered route raises `CapabilityUnavailable`, which the worker
maps to a classified `ENGINE_NOT_READY`; it never returns an empty success.

Route resolution from a `DispatchContext`:

- pipeline comes from the first input ref when it names one (`capture`, `speech`,
  `web_link`, `video_link`). Document/asset refs stay ambiguous and any route
  match must then be unique.
- input subtype comes from the closed payload shape. A `segment` payload with
  `source_text`, or a capture input ref, is the delivered `text` subtype.
- output format comes from the Job options snapshot (default `none`).

`release_gpu` and `close` are real callbacks, not missing attributes: the
protocol server calls them on `engine.release_gpu` and shutdown. This dispatcher
loads no model and holds no GPU lease, so releasing after the worker is idle is
an immediate success; `close` only latches the closed flag.
"""

from __future__ import annotations

import threading
from collections.abc import Mapping
from typing import Any

from transly_engine.protocol.errors import CapabilityUnavailable

from .registry import PipelineRegistry, load_builtin_registry

__all__ = ["PipelineDispatcher", "build_dispatcher"]

_PIPELINE_BY_INPUT_TAG = {
    "capture": "capture",
    "speech": "speech",
    "web": "web_link",
    "video": "video_link",
}


class PipelineDispatcher:
    """Thread-safe facade over one validated registry."""

    __slots__ = ("_registry", "_lock", "_closed", "_active")

    def __init__(self, registry: PipelineRegistry) -> None:
        self._registry = registry
        self._lock = threading.Lock()
        self._closed = False
        self._active = 0

    @property
    def registry(self) -> PipelineRegistry:
        return self._registry

    def dispatch(self, context: Any) -> Mapping[str, Any]:
        with self._lock:
            if self._closed:
                raise CapabilityUnavailable("pipeline dispatcher is closed")
            self._active += 1
        try:
            route = self._resolve(context)
            if route is None:
                raise CapabilityUnavailable("pipeline route is not implemented")
            output = route.handler(context)
            if not isinstance(output, Mapping):
                raise CapabilityUnavailable("pipeline handler returned a non-mapping result")
            return output
        finally:
            with self._lock:
                self._active -= 1

    def release_gpu(self, lease_id: str) -> None:
        """Confirm the idle dispatcher holds no released-on-demand runtime.

        The text route is pure Python, so there is no model memory or GPU lease
        to drop. The protocol server only calls this after the worker is idle;
        a unit still in flight refuses instead of pretending to release.
        """

        with self._lock:
            if self._closed:
                return
            if self._active != 0:
                raise CapabilityUnavailable("pipeline dispatcher is busy")

    def close(self) -> None:
        with self._lock:
            self._closed = True

    def _resolve(self, context: Any):
        with self._lock:
            if self._closed:
                raise CapabilityUnavailable("pipeline dispatcher is closed")
        stage = getattr(context, "stage", None)
        if not isinstance(stage, str):
            return None
        route = self._registry.resolve(
            pipeline=_pipeline_of(context),
            stage=stage,
            input_subtype=_input_subtype_of(context),
            output_format=_output_format_of(context, stage),
        )
        if route is None:
            return None
        return route


def _pipeline_of(context: Any) -> str | None:
    refs = getattr(context, "input_refs", ())
    if not refs:
        return None
    first = refs[0]
    if not isinstance(first, Mapping):
        return None
    tag = first.get("type")
    if isinstance(tag, str):
        return _PIPELINE_BY_INPUT_TAG.get(tag)
    return None


def _input_subtype_of(context: Any) -> str | None:
    payload = getattr(context, "payload", None)
    if isinstance(payload, Mapping):
        if "source_text" in payload:
            return "text"
        if "segments" in payload:
            return "text"
    refs = getattr(context, "input_refs", ())
    if refs and isinstance(refs[0], Mapping) and refs[0].get("type") == "capture":
        return "text"
    return None


def _output_format_of(context: Any, stage: str) -> str:
    """Only `export` selects a file format; every other stage has one output."""

    if stage != "export":
        return "none"
    options = getattr(context, "options", None)
    if not isinstance(options, Mapping):
        return ""
    value = options.get("output_format", "none")
    return value if isinstance(value, str) else ""


def build_dispatcher() -> PipelineDispatcher:
    return PipelineDispatcher(load_builtin_registry())
