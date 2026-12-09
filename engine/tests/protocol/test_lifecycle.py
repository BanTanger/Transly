"""Bounded exit, EOF with a blocked worker, and restricted stderr."""

from __future__ import annotations

import json
import re
import threading
import time

import pytest

import transly_engine.protocol.server as server_module
from support import (
    BlockingDispatcher,
    FixedDispatcher,
    Harness,
    hello_frame,
    id7,
    ping_frame,
    release_frame,
    run_frame,
    shutdown_frame,
)
from transly_engine.protocol.frames import UNKNOWN_REQUEST_ID

_STDERR = re.compile(r"^transly-engine (info|warn|error) [a-z_]{1,32}$")


def _handshake(harness: Harness) -> None:
    harness.send(hello_frame(generation=3))
    assert harness.read()["result"] == {"state": "ready"}


def test_eof_exits_within_three_seconds_even_with_blocked_worker() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        assert dispatcher.started.wait(1.0)
        started = time.monotonic()
        harness.close_input()
        assert harness.join(3.5), "engine did not exit within 3.5s after stdin EOF"
        assert time.monotonic() - started < 3.5
    finally:
        dispatcher.release.set()
        harness.close()


def test_shutdown_before_hello_is_accepted_and_exits() -> None:
    harness = Harness().start()
    try:
        harness.send(shutdown_frame(generation=0, deadline_ms=1000))
        response = harness.read(2.0)
        assert response["result"] == {"accepted": True}
        assert response["engine_generation"] == 0
        assert harness.join(2.0)
        assert harness.exit_code == 0
    finally:
        harness.close()


def test_shutdown_acknowledges_then_exits_within_deadline() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(shutdown_frame(generation=3, deadline_ms=1000))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join(2.0)
        assert harness.exit_code == 0
    finally:
        harness.close()


def test_shutdown_with_blocked_worker_is_bounded() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        assert dispatcher.started.wait(1.0)
        harness.send(shutdown_frame(generation=3, deadline_ms=500))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join(1.5), "shutdown did not stop the control loop"
        assert harness.exit_code == 0
    finally:
        dispatcher.release.set()
        harness.close()


def test_oversized_inbound_frame_is_rejected_and_control_continues() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send_raw(b'{"pad":"' + b"a" * (1 << 20) + b'"}')
        error = harness.read(3.0)
        assert error["kind"] == "error"
        assert error["error"] == {"code": "IPC_FRAME_TOO_LARGE", "retryable": False, "domain_code": None, "component": None}
        assert error["request_id"] == "00000000-0000-7000-8000-000000000000"
        harness.send(ping_frame(generation=3))
        assert harness.read(2.0)["result"] == {"state": "ready"}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_stderr_never_contains_raw_text_or_paths() -> None:
    dispatcher = FixedDispatcher(error=RuntimeError("secret /Users/person/file https://example.com"))
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        error = harness.read(2.0)
        assert error["error"]["code"] == "ENGINE_CRASHED"
        # Cancel the missing job ack, then shut down.
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()
    stderr = harness.stderr.getvalue()
    for line in stderr.splitlines():
        assert _STDERR.fullmatch(line), line
    assert "secret" not in stderr
    assert "/Users" not in stderr
    assert "https://" not in stderr
    assert "Traceback" not in stderr


def test_all_stdout_lines_are_protocol_frames() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(ping_frame(generation=3))
        harness.read()
        harness.send(shutdown_frame(generation=3))
        harness.read()
        assert harness.join()
    finally:
        harness.close()
    for line in harness.raw_stdout.splitlines():
        frame = json.loads(line)
        assert frame["v"] == 1
        assert frame["kind"] in {"response", "error", "event"}


def test_frame_truncated_by_eof_is_rejected_not_processed() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send_partial(json.dumps(ping_frame(generation=3)).encode("utf-8"))
        harness.close_input()
        error = harness.read(2.0)
        assert error["kind"] == "error"
        assert error["request_id"] == UNKNOWN_REQUEST_ID
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert harness.join(3.5)
        assert harness.exit_code == 0
    finally:
        harness.close()


def test_eof_with_blocked_compute_and_pending_release_attempts_close() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        assert dispatcher.started.wait(1.0)
        harness.send(release_frame(generation=3, request_id=id7(61)))
        # Reading this ping proves the control loop handled the release first.
        harness.send(ping_frame(generation=3))
        assert harness.read(2.0)["result"] == {"state": "busy"}

        harness.close_input()
        assert dispatcher.closed.wait(2.0), "dispatcher.close was not attempted"
        assert harness.join(3.5), "engine did not exit within 3.5s after stdin EOF"
        assert harness.exit_code == 0
        # No silent success for a session that still holds the GPU.
        assert dispatcher.release_ids == []
        while True:
            try:
                frame = harness.read(0.3)
            except AssertionError:
                break
            assert frame.get("result") != {"accepted": True}, frame
    finally:
        dispatcher.release.set()
        harness.close()


class _LateDispatcher:
    """Resolved only after shutdown began; records what actually ran."""

    def __init__(self) -> None:
        self.dispatched: list[object] = []
        self.close_calls = 0
        self.closed = threading.Event()

    def dispatch(self, context: object) -> dict[str, object]:
        self.dispatched.append(context)
        return {}

    def close(self) -> None:
        self.close_calls += 1
        self.closed.set()


def test_close_runs_once_for_dispatcher_resolved_after_eof(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    entered = threading.Event()
    gate = threading.Event()
    late = _LateDispatcher()

    def _resolve() -> _LateDispatcher:
        entered.set()
        gate.wait(5.0)
        return late

    monkeypatch.setattr(server_module, "resolve_default_dispatcher", _resolve)
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        assert entered.wait(1.0), "worker never entered the resolver"
        harness.close_input()
        # Close is requested only after the job is cancelled and the worker is
        # stopped; releasing the resolver before that would be a different race.
        deadline = time.monotonic() + 1.0
        while not harness.server._close_requested:
            assert time.monotonic() < deadline, "shutdown never requested close"
            time.sleep(0.005)
        gate.set()
        assert late.closed.wait(2.0), "late dispatcher was never closed"
        assert harness.join(3.5), "engine did not exit within 3.5s after stdin EOF"
        assert harness.exit_code == 0
        assert late.close_calls == 1
        assert late.dispatched == []
    finally:
        gate.set()
        harness.close()
