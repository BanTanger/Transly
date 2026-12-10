"""Pipeline dispatch seam between the protocol control plane and capability code.

T03 owns the control plane only. The real registry arrives with T10, so this
module discovers it lazily and returns a classified ``CapabilityUnavailable``
instead of inventing a unit result when it is absent. Tests and the internal
driver inject a dispatcher directly through :func:`build_server`.
"""

from __future__ import annotations

import importlib
import threading
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from typing import Any, Protocol

from .errors import CapabilityUnavailable, JobCancelled

__all__ = [
    "CancelToken",
    "CapabilityUnavailable",
    "DispatchContext",
    "JobCancelled",
    "PipelineDispatcher",
    "UnavailableDispatcher",
    "resolve_default_dispatcher",
]

ProgressSink = Callable[[int, int | None], None]
"""One stage's progress channel: ``(completed, total_or_None)``.

``total`` is ``None`` when the engine cannot learn it; the host then shows the
count without inventing a percentage.
"""


def _ignore_progress(_completed: int, _total: int | None) -> None:
    """The default sink: a dispatcher that never reports progress."""


_DISPATCHER_MODULES = (
    "transly_engine.pipelines.dispatch",
    "transly_engine.pipelines.registry",
)
_DISPATCHER_FACTORY = "build_dispatcher"


class CancelToken:
    """Cooperative cancellation observed by a dispatcher."""

    __slots__ = ("_event",)

    def __init__(self) -> None:
        self._event = threading.Event()

    def set(self) -> None:
        self._event.set()

    def is_set(self) -> bool:
        return self._event.is_set()

    def wait(self, timeout: float | None = None) -> bool:
        return self._event.wait(timeout)


@dataclass(frozen=True)
class DispatchContext:
    """Everything a stage handler may read for one unit.

    Envelope fields are copied from the frozen request; ``payload`` is the
    closed stage payload (``{"segments": [...]}`` for translate, ``{}``
    otherwise). The handler returns the stage output payload; the protocol layer
    owns the ``UnitResult`` envelope.
    """

    request_id: str
    job_id: str
    generation: int
    engine_generation: int
    unit_key: str
    stage: str
    input_fingerprint: str
    execution_fingerprint: str
    payload: Mapping[str, Any]
    input_refs: tuple[Mapping[str, Any], ...]
    options: Mapping[str, Any]
    cancel: CancelToken = field(default_factory=CancelToken)
    # The stage's byte/page/millisecond progress channel. The protocol layer
    # writes the ``job.progress`` event frame; handlers never build a frame.
    report_progress: ProgressSink = _ignore_progress


class PipelineDispatcher(Protocol):
    """Structural contract for the lazily discovered pipeline registry.

    ``dispatch`` is required. ``release_gpu`` is optional and confirms that a
    GPU session is gone; a dispatcher without it gets a classified release
    failure, never an accepted acknowledgment. ``close`` is optional and runs
    once at shutdown. It can overlap a ``dispatch`` call
    that the OS will not interrupt, or a release that shutdown raced, so it
    must be safe to call from another thread and must not assume compute has
    drained. Rust terminates an engine that cannot confirm release within its
    deadline.
    """

    def dispatch(self, context: DispatchContext) -> Mapping[str, Any]:
        """Return the stage output payload, or raise :class:`CapabilityUnavailable`."""
        ...


class UnavailableDispatcher:
    """Default dispatcher while no pipeline capability is delivered (T10)."""

    def dispatch(self, context: DispatchContext) -> Mapping[str, Any]:
        raise CapabilityUnavailable("no pipeline capability is registered")



    def close(self) -> None:
        return None


def _is_absent_capability(exc: ModuleNotFoundError, module_name: str) -> bool:
    missing = getattr(exc, "name", None)
    return missing in (module_name, "transly_engine", "transly_engine.pipelines")


def resolve_default_dispatcher() -> PipelineDispatcher:
    """Import the real registry only when it exists; otherwise return a classified default.

    A missing T10 package is expected before T10 lands. Any other import failure
    propagates so the worker classifies it as an internal dispatch failure rather
    than pretending the capability is simply absent.
    """
    for module_name in _DISPATCHER_MODULES:
        try:
            module = importlib.import_module(module_name)
        except ModuleNotFoundError as exc:
            if _is_absent_capability(exc, module_name):
                continue
            raise
        factory = getattr(module, _DISPATCHER_FACTORY, None)
        if callable(factory):
            dispatcher = factory()
            if dispatcher is not None:
                return dispatcher
    return UnavailableDispatcher()
