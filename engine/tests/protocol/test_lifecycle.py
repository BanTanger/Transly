"""Bounded exit, EOF with a blocked worker, and restricted stderr."""

from __future__ import annotations

import json
import re
import time

import pytest

from support import (
    BlockingDispatcher,
    FixedDispatcher,
    Harness,
    hello_frame,
    ping_frame,
    run_frame,
    shutdown_frame,
)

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
        assert error["error"] == {"code": "IPC_FRAME_TOO_LARGE", "retryable": False}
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
