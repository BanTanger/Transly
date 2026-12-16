"""Engine control plane over stdin/stdout JSONL.

The control thread reads one frame at a time and answers ``hello``, ``ping``,
``cancel``, ``release_gpu`` and ``shutdown`` without waiting for pipeline
compute. ``run`` is queued to :class:`~transly_engine.protocol.worker.WorkerExecutor`.
stdout carries only protocol frames; stderr carries only classified
``transly-engine <level> <class>`` diagnostic lines.
"""

from __future__ import annotations

import inspect
import hashlib
import json
import os
import queue
import sys
import threading
import time
from collections import OrderedDict
from collections.abc import Callable, Mapping
from typing import Any, BinaryIO, TextIO

from transly_engine.generated import ContractViolation, validate

from .dispatch import (
    CancelToken,
    CapabilityUnavailable,
    DispatchContext,
    PipelineDispatcher,
    resolve_default_dispatcher,
)
from .errors import Diagnostics, ProtocolFault, TransportCode
from .frames import (
    MAX_FRAME_BYTES,
    UNKNOWN_REQUEST_ID,
    FrameReader,
    FrameWriter,
    accepted_response,
    error_frame,
    safe_generation,
    safe_request_id,
    state_response,
)
from .worker import JobHandle, WorkerExecutor

__all__ = ["EngineServer", "build_server", "main"]

_METHODS = frozenset({
    "engine.hello", "engine.ping", "engine.run", "engine.cancel",
    "engine.release_gpu", "engine.shutdown",
})
_ENGINE_STATES = frozenset({"ready", "busy", "stopping"})
_EOF_EXIT_DEADLINE_MS = 3000
_MAX_SHUTDOWN_MS = 60_000
_COMPLETED_LIMIT = 128
_PROGRESS_INTERVAL_SECONDS = 0.1
"""Minimum gap between two progress events for one running unit."""
_RELEASE_WAIT_SECONDS = 1.5
"""How long a release may wait for active dispatch to drain.

Rust abandons an unconfirmed release after two seconds and kills the process, so
the engine reports its failure inside that window instead of waiting forever.
"""
_RELEASE_POLL_SECONDS = 0.05


def _fingerprint(frame: Mapping[str, Any]) -> str:
    canonical = json.dumps(
        frame,
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def _require_run_invariants(
    params: Mapping[str, Any],
    request_id: str,
    engine_generation: int,
) -> None:
    """Checks Rust enforces after typed deserialization but JSON Schema omits."""
    def _reject() -> None:
        raise ProtocolFault(
            TransportCode.PROTOCOL_MISMATCH,
            request_id=request_id,
            engine_generation=engine_generation,
            fatal=True,
        )

    if not params["input_refs"]:
        _reject()
    unit = params["unit"]
    if unit["stage"] == "translate":
        payload = unit["payload"]
        if not isinstance(payload, Mapping) or not payload.get("segments"):
            _reject()


class EngineServer:
    """Blocking JSONL control loop for one engine process generation."""

    def __init__(
        self,
        *,
        stdin: BinaryIO,
        stdout: BinaryIO,
        stderr: TextIO | None = None,
        dispatcher: PipelineDispatcher | None = None,
        max_frame_bytes: int = MAX_FRAME_BYTES,
    ) -> None:
        self._reader = FrameReader(stdin, max_frame_bytes)
        self._writer = FrameWriter(
            stdout,
            max_bytes=max_frame_bytes,
            validate_frame=self._validate_outbound,
        )
        self._diagnostics = Diagnostics(stderr)
        self._dispatcher = dispatcher
        self._dispatcher_lock = threading.Lock()
        self._worker = WorkerExecutor(
            self._writer,
            self._diagnostics,
            self._resolve_dispatcher,
            self._on_finished,
        )
        self._lock = threading.Lock()
        self._jobs: dict[tuple[str, int], JobHandle] = {}
        self._request_index: dict[str, tuple[str, int]] = {}
        self._progress_seq: dict[tuple[str, int], int] = {}
        self._completed: OrderedDict[str, tuple[str, Mapping[str, Any]]] = OrderedDict()
        self._lifecycle_queue: queue.Queue[Callable[[], None] | None] = queue.Queue()
        self._lifecycle_thread: threading.Thread | None = None
        self._close_thread: threading.Thread | None = None
        self._close_lock = threading.Lock()
        self._close_requested = False
        self._close_claimed = False
        self._generation = 0
        self._session_nonce: str | None = None
        self._data_endpoint: str | None = None
        self._handshaken = False
        self._stopping = threading.Event()
        self._released = threading.Event()
        self._shutdown_started = False
        self._worker_started = False
        self._exit_code = 0

    # -- outbound ---------------------------------------------------------

    def _validate_outbound(self, frame: Mapping[str, Any]) -> None:
        kind = frame.get("kind")
        if kind == "response":
            validate("EngineResponse", frame)
        elif kind == "error":
            validate("EngineErrorFrame", frame)
        elif kind == "event":
            validate("EngineEvent", frame)
        else:
            raise ValueError("unsupported outbound frame kind")

    def _progress_sink(
        self, job_id: str, generation: int, stage: str
    ) -> tuple[Callable[[int, int | None], None], Callable[[], None]]:
        """One throttled ``job.progress`` writer for one running unit.

        The host merges progress to at most one event per 100ms (design
        15-data-model §2.9); flush the latest count before the unit response.
        A frame that cannot be written only loses a progress tick, so it never
        fails the Job.
        """

        last_at = float("-inf")
        pending: tuple[int, int | None] | None = None

        def sink(completed: int, total: int | None) -> None:
            nonlocal pending
            if total is not None and completed > total:
                total = None
            pending = (completed, total)
            if completed == total or time.monotonic() - last_at >= _PROGRESS_INTERVAL_SECONDS:
                flush()

        def flush() -> None:
            nonlocal pending, last_at
            if pending is None:
                return
            completed, total = pending
            pending = None
            last_at = time.monotonic()
            with self._lock:
                key = (job_id, generation)
                sequence = self._progress_seq.get(key, 0) + 1
                self._progress_seq[key] = sequence
            frame = {
                "v": 1,
                "kind": "event",
                "engine_generation": self._generation,
                "job_id": job_id,
                "generation": generation,
                "source_seq": sequence,
                "type": "job.progress",
                "payload": {
                    "stage": stage,
                    "completed": max(0, completed),
                    "total": total,
                },
            }
            try:
                self._writer.write(frame)
            except (BrokenPipeError, OSError, ValueError):
                return

        return sink, flush

    def _write_state(self, request_id: str | None, state: str) -> None:
        if state not in _ENGINE_STATES:
            raise ValueError(f"invalid engine state {state!r}")
        self._writer.write(state_response(request_id, self._generation, state))

    def _write_accepted(self, request_id: str | None) -> None:
        self._writer.write(accepted_response(request_id, self._generation))

    def _write_error(
        self,
        request_id: str | None,
        engine_generation: int | None,
        code: TransportCode,
        retryable: bool,
    ) -> None:
        self._writer.write(
            error_frame(request_id, engine_generation, code, retryable)
        )

    def _handle_fault(self, fault: ProtocolFault) -> None:
        request_id = safe_request_id(fault.request_id)
        generation = safe_generation(fault.engine_generation, self._generation)
        self._write_error(request_id, generation, fault.code, fault.retryable)
        if fault.code is TransportCode.IPC_FRAME_TOO_LARGE:
            self._diagnostics.emit("warn", "frame_too_large")
        else:
            self._diagnostics.emit("error", "protocol_error")

    # -- lifecycle --------------------------------------------------------

    def _start_worker(self) -> None:
        if not self._worker_started:
            self._worker.start()
            self._worker_started = True

    def _resolve_dispatcher(self) -> PipelineDispatcher:
        with self._dispatcher_lock:
            if self._dispatcher is None:
                self._dispatcher = resolve_default_dispatcher()
            dispatcher = self._dispatcher
        with self._close_lock:
            close = self._claim_close_locked()
        if close is not None:
            self._start_close_thread(close)
        return dispatcher

    def _on_finished(
        self,
        handle: JobHandle,
        response: Mapping[str, Any] | None,
    ) -> None:
        with self._lock:
            self._jobs.pop((handle.job_id, handle.generation), None)
            self._request_index.pop(handle.context.request_id, None)
            if response is not None:
                self._completed[handle.context.request_id] = (
                    handle.fingerprint,
                    response,
                )
                while len(self._completed) > _COMPLETED_LIMIT:
                    self._completed.popitem(last=False)

    def _submit_lifecycle(self, task: Callable[[], None]) -> None:
        thread: threading.Thread | None = None
        with self._lock:
            if self._lifecycle_thread is None:
                thread = threading.Thread(
                    target=self._lifecycle_loop,
                    name="transly-engine-lifecycle",
                    daemon=True,
                )
                self._lifecycle_thread = thread
        if thread is not None:
            thread.start()
        self._lifecycle_queue.put(task)

    def _lifecycle_loop(self) -> None:
        while True:
            task = self._lifecycle_queue.get()
            if task is None:
                return
            try:
                task()
            except BaseException:
                self._diagnostics.emit("error", "release_failed")

    def _join_lifecycle(self, deadline: float) -> None:
        with self._lock:
            thread = self._lifecycle_thread
        if thread is None:
            return
        self._lifecycle_queue.put(None)
        thread.join(max(0.0, deadline - time.monotonic()))

    def _request_close(self) -> None:
        """Mark close required at shutdown and claim it for the dispatcher so far.

        A resolution still in flight claims the same close when it returns, so
        the late dispatcher is closed too. The claim is the only way a close
        thread starts, which keeps the hook to one invocation.
        """
        close: Callable[[], None] | None = None
        with self._close_lock:
            self._close_requested = True
            if self._dispatcher is not None:
                close = self._claim_close_locked()
        if close is not None:
            self._start_close_thread(close)

    def _claim_close_locked(self) -> Callable[[], None] | None:
        """Claim the one close hook.

        Call with ``_close_lock`` held and ``_dispatcher`` set.
        """
        if not self._close_requested or self._close_claimed:
            return None
        self._close_claimed = True
        close = getattr(self._dispatcher, "close", None)
        return close if callable(close) else None

    def _start_close_thread(self, close: Callable[[], None]) -> None:
        thread = threading.Thread(
            target=self._close_dispatcher,
            args=(close,),
            name="transly-engine-close",
            daemon=True,
        )
        with self._lock:
            self._close_thread = thread
        thread.start()

    def _close_dispatcher(self, close: Callable[[], None]) -> None:
        try:
            close()
        except BaseException:
            self._diagnostics.emit("error", "release_failed")
    def _shutdown(self, deadline_ms: int) -> None:
        with self._lock:
            if self._shutdown_started:
                return
            self._shutdown_started = True
        with self._lock:
            for handle in self._jobs.values():
                handle.context.cancel.set()
        self._stopping.set()
        deadline = time.monotonic() + min(max(0, deadline_ms), _MAX_SHUTDOWN_MS) / 1000
        self._worker.stop()
        # Closing the session must not wait for a native call that never
        # returns or for a release ahead of it in the lifecycle queue; the
        # process still exits at the deadline.
        self._request_close()
        if self._worker_started:
            self._worker.join(max(0.0, deadline - time.monotonic()))
        self._join_lifecycle(deadline)
        with self._lock:
            close_thread = self._close_thread
        if close_thread is not None:
            close_thread.join(max(0.0, deadline - time.monotonic()))
        self._writer.close(max(0.0, min(1.0, deadline - time.monotonic())))

    # -- control loop -----------------------------------------------------

    def run(self) -> int:
        self._start_worker()
        self._diagnostics.emit("info", "engine_started")
        try:
            while not self._stopping.is_set():
                try:
                    frame = self._reader.read()
                except ProtocolFault as fault:
                    self._handle_fault(fault)
                    if fault.fatal:
                        self._exit_code = 2
                        break
                    continue
                if frame is None:
                    self._shutdown(_EOF_EXIT_DEADLINE_MS)
                    break
                try:
                    fatal = self._handle_frame(frame)
                except ProtocolFault as fault:
                    self._handle_fault(fault)
                    fatal = fault.fatal
                except Exception:
                    self._diagnostics.emit("error", "protocol_error")
                    self._write_error(
                        UNKNOWN_REQUEST_ID,
                        self._generation,
                        TransportCode.PROTOCOL_MISMATCH,
                        False,
                    )
                    fatal = True
                if fatal:
                    self._exit_code = 2
                    break
        except (BrokenPipeError, KeyboardInterrupt):
            pass
        finally:
            self._shutdown(_EOF_EXIT_DEADLINE_MS)
            self._diagnostics.emit("info", "engine_stopped")
        return self._exit_code

    def serve_forever(self) -> int:
        return self.run()

    def wait_closed(self, timeout: float = 1.0) -> None:
        """Join the worker and lifecycle daemon threads for tests and the driver.

        Bounded so a dispatcher that never returns cannot hang the caller; the
        real process still exits through ``entry.py``.
        """
        deadline = time.monotonic() + max(0.0, timeout)
        try:
            if self._worker_started:
                self._worker.join(max(0.0, deadline - time.monotonic()))
            with self._lock:
                threads = (self._lifecycle_thread, self._close_thread)
            for thread in threads:
                if thread is not None:
                    thread.join(max(0.0, deadline - time.monotonic()))
        except RuntimeError:
            # A thread that was never started has nothing to join.
            return

    def _handle_frame(self, frame: Mapping[str, Any]) -> bool:
        request_id = safe_request_id(frame.get("request_id"))
        engine_generation = safe_generation(frame.get("engine_generation"), self._generation)
        method = frame.get("method")
        version = frame.get("v")
        if (
            type(version) is not int
            or version != 1
            or frame.get("kind") != "request"
            or not isinstance(method, str)
        ):
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=engine_generation,
                fatal=True,
            )
        if method not in _METHODS:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=engine_generation,
                fatal=True,
            )
        try:
            validate("EngineRequest", frame)
        except ContractViolation:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=engine_generation,
                fatal=True,
            ) from None
        if method == "engine.hello":
            return self._hello(frame, request_id)
        if not self._handshaken:
            if method == "engine.shutdown":
                return self._shutdown_frame(frame, request_id)
            self._write_error(
                request_id,
                engine_generation,
                TransportCode.ENGINE_NOT_READY,
                True,
            )
            return False
        if engine_generation != self._generation:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=self._generation,
                fatal=True,
            )
        if method == "engine.ping":
            return self._ping(request_id)
        if method == "engine.run":
            return self._run(frame, request_id)
        if method == "engine.cancel":
            return self._cancel(frame, request_id)
        if method == "engine.release_gpu":
            return self._release_gpu(frame, request_id)
        return self._shutdown_frame(frame, request_id)

    def _hello(self, frame: Mapping[str, Any], request_id: str) -> bool:
        params = frame["params"]
        if self._handshaken:
            same_session = (
                params["session_nonce"] == self._session_nonce
                and params["engine_generation"] == self._generation
                and frame["engine_generation"] == self._generation
                and params["data_endpoint"] == self._data_endpoint
            )
            if same_session:
                self._write_state(request_id, "ready")
                return False
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=self._generation,
                fatal=True,
            )
        if params["engine_generation"] != frame["engine_generation"]:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=frame["engine_generation"],
                fatal=True,
            )
        if not isinstance(params["data_endpoint"], str) or not params["data_endpoint"]:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=frame["engine_generation"],
                fatal=True,
            )
        self._generation = frame["engine_generation"]
        self._session_nonce = params["session_nonce"]
        self._data_endpoint = params["data_endpoint"]
        self._handshaken = True
        self._diagnostics.emit("info", "handshake_ready")
        self._write_state(request_id, "ready")
        return False

    def _ping(self, request_id: str) -> bool:
        if self._stopping.is_set():
            state = "stopping"
        else:
            with self._lock:
                state = "busy" if self._jobs else "ready"
        self._write_state(request_id, state)
        return False

    def _run(self, frame: Mapping[str, Any], request_id: str) -> bool:
        params = frame["params"]
        fingerprint = _fingerprint(frame)
        replay: Mapping[str, Any] | None = None
        reject_duplicate = False
        key: tuple[str, int] | None = None
        with self._lock:
            cached = self._completed.get(request_id)
            if cached is not None:
                cached_fingerprint, response = cached
                if cached_fingerprint != fingerprint:
                    raise ProtocolFault(
                        TransportCode.PROTOCOL_MISMATCH,
                        request_id=request_id,
                        engine_generation=self._generation,
                        fatal=True,
                    )
                replay = response
            elif request_id in self._request_index:
                reject_duplicate = True
            else:
                key = (params["job_id"], params["generation"])
                if key in self._jobs:
                    reject_duplicate = True
        if replay is not None:
            self._writer.write(replay)
            return False
        if reject_duplicate:
            self._write_error(
                request_id,
                self._generation,
                TransportCode.ENGINE_NOT_READY,
                True,
            )
            return False
        if self._released.is_set() or self._stopping.is_set():
            self._write_error(
                request_id,
                self._generation,
                TransportCode.ENGINE_NOT_READY,
                True,
            )
            return False
        _require_run_invariants(params, request_id, self._generation)
        unit = params["unit"]
        unit_request = {
            "schema_version": 1,
            "type": "unit_request",
            "request_id": request_id,
            "job_id": params["job_id"],
            "generation": params["generation"],
            "unit_key": unit["unit_key"],
            "stage": unit["stage"],
            "input_fingerprint": unit["input_fingerprint"],
            "execution_fingerprint": unit["execution_fingerprint"],
            "payload": unit["payload"],
        }
        try:
            validate("UnitRequest", unit_request)
        except ContractViolation:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=self._generation,
                fatal=True,
            ) from None
        report, flush = self._progress_sink(params["job_id"], params["generation"], unit["stage"])
        context = DispatchContext(
            request_id=request_id,
            job_id=params["job_id"],
            generation=params["generation"],
            engine_generation=self._generation,
            unit_key=unit["unit_key"],
            stage=unit["stage"],
            input_fingerprint=unit["input_fingerprint"],
            execution_fingerprint=unit["execution_fingerprint"],
            payload=unit["payload"],
            input_refs=tuple(params["input_refs"]),
            options=params["options"],
            cancel=CancelToken(),
            report_progress=report,
        )
        handle = JobHandle(
            context=context,
            unit_request=unit_request,
            fingerprint=fingerprint,
            flush_progress=flush,
        )
        assert key is not None
        with self._lock:
            self._jobs[key] = handle
            self._request_index[request_id] = key
        self._worker.submit(handle)
        return False

    def _cancel(self, frame: Mapping[str, Any], request_id: str) -> bool:
        params = frame["params"]
        with self._lock:
            handle = self._jobs.get((params["job_id"], params["generation"]))
        if handle is not None:
            handle.context.cancel.set()
        self._write_accepted(request_id)
        return False

    def _release_gpu(self, frame: Mapping[str, Any], request_id: str) -> bool:
        params = frame["params"]
        if params["engine_generation"] != self._generation:
            raise ProtocolFault(
                TransportCode.PROTOCOL_MISMATCH,
                request_id=request_id,
                engine_generation=self._generation,
                fatal=True,
            )
        self._released.set()
        with self._lock:
            for handle in self._jobs.values():
                handle.context.cancel.set()
        self._submit_lifecycle(
            lambda: self._release_task(request_id, params["lease_id"])
        )
        return False

    def _release_task(self, request_id: str, lease_id: str) -> None:
        if not self._wait_for_release_idle():
            if self._stopping.is_set():
                # Shutdown owns teardown; Rust waits for process death rather
                # than an acknowledgment the engine cannot prove.
                return
            self._diagnostics.emit("error", "release_failed")
            self._write_release_failure(request_id)
            return
        if self._stopping.is_set():
            return
        try:
            dispatcher = self._resolve_dispatcher()
            if self._stopping.is_set():
                # Resolution outlived a shutdown that has already claimed
                # close; releasing now would race the close hook.
                return
            release = getattr(dispatcher, "release_gpu", None)
            if not callable(release):
                # A dispatcher without the hook cannot confirm the session is
                # gone, so the release is never acknowledged as successful.
                self._diagnostics.emit("error", "release_failed")
                self._write_release_failure(request_id)
                return
            completion = release(lease_id)
            if inspect.isawaitable(completion):
                if inspect.iscoroutine(completion):
                    completion.close()
                self._diagnostics.emit("error", "release_failed")
                self._write_release_failure(request_id)
                return
        except CapabilityUnavailable:
            self._write_error(
                request_id,
                self._generation,
                TransportCode.ENGINE_NOT_READY,
                True,
            )
            return
        except BaseException:
            self._diagnostics.emit("error", "release_failed")
            self._write_release_failure(request_id)
            return
        try:
            self._write_accepted(request_id)
        except (BrokenPipeError, OSError, ValueError):
            return

    def _wait_for_release_idle(self) -> bool:
        """Wait cooperatively and boundedly for the active dispatch to drain."""
        deadline = time.monotonic() + _RELEASE_WAIT_SECONDS
        while True:
            remaining = deadline - time.monotonic()
            if self._worker.wait_idle(
                min(_RELEASE_POLL_SECONDS, max(0.0, remaining))
            ):
                return True
            if remaining <= 0 or self._stopping.is_set():
                return False

    def _write_release_failure(self, request_id: str) -> None:
        try:
            self._write_error(
                request_id,
                self._generation,
                TransportCode.ENGINE_CRASHED,
                True,
            )

        except (BrokenPipeError, OSError, ValueError):
            return

    def _shutdown_frame(self, frame: Mapping[str, Any], request_id: str) -> bool:
        params = frame["params"]
        self._write_accepted(request_id)
        self._shutdown(int(params["deadline_ms"]))
        return False


def build_server(
    dispatcher: PipelineDispatcher | None = None,
    *,
    stdin: BinaryIO | None = None,
    stdout: BinaryIO | None = None,
    stderr: TextIO | None = None,
) -> EngineServer:
    """Build a server for tests, the driver and ``entry.py``.

    ``dispatcher`` is the injectable pipeline seam. When omitted, the real
    registry is imported lazily on the first ``engine.run``; before T10 it
    resolves to a classified ``ENGINE_NOT_READY`` dispatcher.
    """
    if stdin is None:
        stdin = getattr(sys.stdin, "buffer", sys.stdin)
    if stdout is None:
        stdout = getattr(sys.stdout, "buffer", sys.stdout)
    return EngineServer(
        stdin=stdin,
        stdout=stdout,
        stderr=stderr,
        dispatcher=dispatcher,
    )


def _isolate_protocol_streams() -> tuple[BinaryIO, BinaryIO]:
    """Keep protocol frames on the original stdout pipe and send text to stderr.

    Third-party libraries that print from Python would otherwise corrupt the
    protocol stream. The duplicate keeps the real stdout for frames; fd 1 is
    pointed at stderr so accidental text never becomes a frame. Raises when the
    duplicate cannot be made: serving on the shared stdout is not an option.
    """
    sys.stdout.flush()
    sys.stderr.flush()
    protocol_fd = os.dup(1)
    os.dup2(2, 1)
    return (
        getattr(sys.stdin, "buffer", sys.stdin),
        os.fdopen(protocol_fd, "wb"),
    )


def _configure_test_fixtures(argv: list[str] | None) -> None:
    """Enable the OCR/ASR/image/pdf/video/web fixture seams only through the explicit engine argument.

    ``TRANSLY_OCR_FIXTURE`` and ``TRANSLY_ASR_FIXTURE`` are never read by the
    engine; the seams are reachable only when the process is launched with
    ``--test-fixtures <dir>`` (which only the developer driver passes). The
    inherited environment variables are scrubbed here so no later layer can read
    them either.
    """

    os.environ.pop("TRANSLY_OCR_FIXTURE", None)
    os.environ.pop("TRANSLY_ASR_FIXTURE", None)
    if argv is None:
        argv = sys.argv[1:]
    directory: str | None = None
    index = 0
    while index < len(argv):
        argument = argv[index]
        if argument == "--test-fixtures":
            if index + 1 < len(argv):
                directory = argv[index + 1]
                index += 1
        index += 1
    from transly_engine.asr.fixtures import configure_test_fixtures as configure_asr
    from transly_engine.hardsub.fixtures import configure_test_fixtures as configure_hardsub
    from transly_engine.image.fixtures import (
        configure_test_fixtures as configure_image_fixtures,
    )
    from transly_engine.ocr.fixtures import configure_test_fixtures
    from transly_engine.pdf.fixtures import configure_test_fixtures as configure_pdf_fixtures
    from transly_engine.video.fixtures import configure_test_fixtures as configure_video
    from transly_engine.web.fixtures import configure_test_fixtures as configure_web

    configure_test_fixtures(directory)
    configure_asr(directory)
    configure_image_fixtures(directory)
    configure_web(directory)
    configure_pdf_fixtures(directory)
    configure_video(directory)
    configure_hardsub(directory)


def main(
    argv: list[str] | None = None,
    *,
    stdin: BinaryIO | None = None,
    stdout: BinaryIO | None = None,
    stderr: TextIO | None = None,
    dispatcher: PipelineDispatcher | None = None,
) -> int:
    """Run the engine control loop and return a process exit code."""
    _configure_test_fixtures(argv)
    if stdin is None and stdout is None:
        try:
            stdin, stdout = _isolate_protocol_streams()
        except (OSError, AttributeError, ValueError):
            # Without the duplicate, library prints would land on the protocol
            # stream; refuse to serve instead of shipping a corrupt channel.
            try:
                Diagnostics().emit("error", "engine_crashed")
            except BaseException:
                pass
            return 1
    server = build_server(
        dispatcher,
        stdin=stdin,
        stdout=stdout,
        stderr=stderr,
    )
    try:
        return server.run()
    except BaseException:
        try:
            server._diagnostics.emit("error", "engine_crashed")
        except BaseException:
            pass
        return 1
