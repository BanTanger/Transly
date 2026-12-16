"""Single worker executor: pipeline compute never runs on the control thread.

The control thread reads, answers ``ping`` and ``cancel``, and watches stdin
EOF. Work is queued here, so a blocking native call cannot delay control frames.
The executor is a daemon thread; shutdown and EOF stay bounded even when a
dispatcher never returns.
"""

from __future__ import annotations

import queue
import threading
import time
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Callable

from transly_engine.generated import ContractViolation, validate

from .dispatch import (
    CapabilityUnavailable,
    DispatchContext,
    JobCancelled,
    PipelineDispatcher,
    UnavailableDispatcher,
)
from .errors import CapabilityFailure, Diagnostics, DispatchContractError, TransportCode
from .frames import FrameWriter, error_frame, unit_response

__all__ = [
    "DispatchContractError",
    "JobHandle",
    "WorkerExecutor",
    "build_unit_result",
]


@dataclass
class JobHandle:
    """One accepted ``engine.run`` request, independent of the transport generation."""

    context: DispatchContext
    unit_request: Mapping[str, Any]
    fingerprint: str
    started_at: float | None = None
    flush_progress: Callable[[], None] | None = None

    @property
    def job_id(self) -> str:
        return self.context.job_id

    @property
    def generation(self) -> int:
        return self.context.generation


def _require_nonempty_translation(unit_result: Mapping[str, Any]) -> None:
    if unit_result.get("stage") != "translate":
        return
    result = unit_result.get("result")
    if not isinstance(result, Mapping):
        raise DispatchContractError("translate result must be an object")
    segments = result.get("segments")
    if not isinstance(segments, list) or not segments:
        raise DispatchContractError("translate result must carry segments")
    for segment in segments:
        if not isinstance(segment, Mapping):
            raise DispatchContractError("translate segment must be an object")
        text = segment.get("text")
        if not isinstance(text, str) or not text:
            raise DispatchContractError("translate segment text must be non-empty")
        if not isinstance(segment.get("segment_id"), str):
            raise DispatchContractError("translate segment id must be a string")


def build_unit_result(handle: JobHandle, output: Mapping[str, Any]) -> dict[str, Any]:
    """Wrap dispatcher output in the frozen ``UnitResult`` and prove the exchange.

    A dispatcher may return either the stage output payload (preferred) or a full
    ``UnitResult``. Both are validated against the generated schema and the
    request/result bijection, so a wrong or dropped segment id can never reach
    Rust as a successful translation.
    """
    if not isinstance(output, Mapping):
        raise DispatchContractError("dispatch output must be a mapping")
    context = handle.context
    if output.get("type") == "unit_result":
        unit_result: dict[str, Any] = dict(output)
    else:
        unit_result = {
            "schema_version": 1,
            "type": "unit_result",
            "request_id": context.request_id,
            "job_id": context.job_id,
            "generation": context.generation,
            "unit_key": context.unit_key,
            "stage": context.stage,
            "result": dict(output),
        }
    try:
        validate("UnitResult", unit_result)
        validate("UnitExchange", {"request": handle.unit_request, "result": unit_result})
    except ContractViolation as exc:
        raise DispatchContractError("unit result violates the frozen contract") from exc
    _require_nonempty_translation(unit_result)
    return unit_result


class WorkerExecutor:
    """Runs ``engine.run`` jobs serially on a daemon thread."""

    def __init__(
        self,
        writer: FrameWriter,
        diagnostics: Diagnostics,
        dispatcher_factory: Callable[[], PipelineDispatcher],
        on_finished: Callable[[JobHandle, Mapping[str, Any] | None], None],
    ) -> None:
        self._writer = writer
        self._diagnostics = diagnostics
        self._dispatcher_factory = dispatcher_factory
        self._on_finished = on_finished
        self._queue: queue.Queue[JobHandle | None] = queue.Queue()
        self._thread = threading.Thread(
            target=self._run,
            name="transly-engine-worker",
            daemon=True,
        )
        self._idle = threading.Condition()
        self._active = 0
        self._dispatcher: PipelineDispatcher | None = None
        self._stopping = threading.Event()

    @property
    def thread(self) -> threading.Thread:
        return self._thread


    def start(self) -> None:
        self._thread.start()

    def submit(self, handle: JobHandle) -> None:
        self._queue.put(handle)

    def stop(self) -> None:
        self._stopping.set()
        self._queue.put(None)

    def join(self, timeout: float | None = None) -> None:
        self._thread.join(timeout)

    def wait_idle(self, timeout: float | None = None) -> bool:
        """Wait until no dispatcher call is executing. Queued jobs have no session yet."""
        with self._idle:
            return self._idle.wait_for(lambda: self._active == 0, timeout)

    def _resolve_dispatcher(self) -> PipelineDispatcher:
        if self._dispatcher is None:
            self._dispatcher = self._dispatcher_factory()
        return self._dispatcher

    def _run(self) -> None:
        while True:
            handle = self._queue.get()
            if handle is None:
                return
            self._execute(handle)

    def _execute(self, handle: JobHandle) -> None:
        with self._idle:
            self._active += 1
        started = time.monotonic()
        response: Mapping[str, Any] | None = None
        try:
            if handle.context.cancel.is_set() or self._stopping.is_set():
                response = self._cancelled(handle)
                return
            handle.started_at = started
            dispatcher = self._resolve_dispatcher()
            # Lazy resolution can outlive a shutdown that arrived mid-import;
            # the cancelled job must not start new compute or race close().
            if handle.context.cancel.is_set() or self._stopping.is_set():
                response = self._cancelled(handle)
                return
            output = dispatcher.dispatch(handle.context)
            if handle.context.cancel.is_set() or self._stopping.is_set():
                response = self._cancelled(handle)
                return
            unit_result = build_unit_result(handle, output)
            response = unit_response(
                handle.context.request_id,
                handle.context.engine_generation,
                unit_result,
            )
        except CapabilityFailure as failure:
            # A classified domain failure (a closed VL_* code) crosses the
            # boundary with its domain code and retry flag so the Rust worker can
            # populate Job.error.domain_code instead of collapsing every video
            # rejection into a retryable engine_not_ready.
            response = error_frame(
                handle.context.request_id,
                handle.context.engine_generation,
                TransportCode.ENGINE_NOT_READY,
                failure.retryable,
                domain_code=failure.domain_code,
            )
        except CapabilityUnavailable as unavailable:
            response = error_frame(
                handle.context.request_id,
                handle.context.engine_generation,
                TransportCode.ENGINE_NOT_READY,
                True,
                component=unavailable.component,
            )
        except JobCancelled:
            response = self._cancelled(handle)
        except DispatchContractError:
            self._diagnostics.emit("error", "dispatch_failed")
            response = self._crashed(handle)
        except BaseException:
            # A dispatcher failure is a classified job failure, never a fabricated
            # result. No exception text, path or traceback reaches stderr.
            self._diagnostics.emit("error", "dispatch_failed")
            response = self._crashed(handle)
        finally:
            if response is not None and handle.flush_progress is not None:
                handle.flush_progress()
            # Once the host sees the reply it may immediately submit cleanup or
            # retry the failed stage with the same job generation.
            self._on_finished(handle, response)
            if response is not None:
                self._write(handle, response)
            with self._idle:
                self._active -= 1
                self._idle.notify_all()

    def _write(self, handle: JobHandle, response: Mapping[str, Any]) -> None:
        try:
            self._writer.write(response)
        except Exception:
            # A frame that cannot be encoded (for example a result over 1 MiB)
            # is rejected as a transport error; the control loop stays alive.
            self._diagnostics.emit("warn", "frame_too_large")
            try:
                self._writer.write(
                    error_frame(
                        handle.context.request_id,
                        handle.context.engine_generation,
                        TransportCode.IPC_FRAME_TOO_LARGE,
                        False,
                    )
                )
            except Exception:
                self._stopping.set()

    def _cancelled(self, handle: JobHandle) -> Mapping[str, Any]:
        return error_frame(
            handle.context.request_id,
            handle.context.engine_generation,
            TransportCode.CAPTURE_CANCELLED,
            False,
        )

    def _crashed(self, handle: JobHandle) -> Mapping[str, Any]:
        return error_frame(
            handle.context.request_id,
            handle.context.engine_generation,
            TransportCode.ENGINE_CRASHED,
            True,
        )


def unavailable_dispatcher() -> UnavailableDispatcher:
    """Small helper for tests that want the classified default."""
    return UnavailableDispatcher()
