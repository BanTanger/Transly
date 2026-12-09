"""Handshake, generation gate and protocol rejection."""

from __future__ import annotations

import json
import re

from support import Harness, hello_frame, id7, ping_frame

_STDERR = re.compile(r"^transly-engine (info|warn|error) [a-z_]{1,32}$")


def _assert_stderr_grammar(text: str) -> None:
    for line in text.splitlines():
        assert _STDERR.fullmatch(line), line
    assert "Traceback" not in text
    assert "/" not in text


def test_hello_responds_ready_and_echoes_generation() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3))
        response = harness.read()
        assert response == {
            "v": 1,
            "kind": "response",
            "request_id": id7(1),
            "engine_generation": 3,
            "result": {"state": "ready"},
        }
        harness.send(ping_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        _assert_stderr_grammar(harness.stderr.getvalue())
        assert "transly-engine info handshake_ready" in harness.stderr.getvalue()
    finally:
        harness.close()


def test_ping_before_hello_is_not_ready_and_engine_keeps_serving() -> None:
    harness = Harness().start()
    try:
        harness.send(ping_frame(generation=3))
        error = harness.read()
        assert error["kind"] == "error"
        assert error["error"] == {"code": "ENGINE_NOT_READY", "retryable": True, "domain_code": None, "component": None}
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        assert harness.exit_code is None
    finally:
        harness.close()


def test_incompatible_protocol_version_is_fatal() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3, protocol_version=2))
        error = harness.read()
        assert error["kind"] == "error"
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_old_engine_generation_is_rejected_without_running() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3))
        harness.read()
        harness.send(ping_frame(generation=2))
        error = harness.read()
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert error["engine_generation"] == 3
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_second_hello_with_same_session_is_idempotent() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3, nonce=id7(2)))
        harness.read()
        harness.send(hello_frame(generation=3, nonce=id7(2), request_id=id7(4)))
        assert harness.read()["result"] == {"state": "ready"}
        assert harness.exit_code is None
    finally:
        harness.close()


def test_second_hello_with_different_session_is_fatal() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3, nonce=id7(2)))
        harness.read()
        harness.send(hello_frame(generation=3, nonce=id7(5), request_id=id7(4)))
        error = harness.read()
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_empty_data_endpoint_is_rejected() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3, data_endpoint=""))
        error = harness.read()
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_unknown_method_is_fatal() -> None:
    harness = Harness().start()
    try:
        harness.send(
            {
                "v": 1,
                "kind": "request",
                "request_id": id7(1),
                "engine_generation": 3,
                "method": "engine.unknown",
                "params": {},
            }
        )
        error = harness.read()
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert error["request_id"] == id7(1)
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_malformed_frame_replies_with_unknown_request_id_and_keeps_serving() -> None:
    harness = Harness().start()
    try:
        harness.send_raw(b"{not json")
        error = harness.read()
        assert error["kind"] == "error"
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False, "domain_code": None, "component": None}
        assert error["request_id"] == "00000000-0000-7000-8000-000000000000"
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        assert harness.exit_code is None
    finally:
        harness.close()


def test_stdout_carries_only_frames() -> None:
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3))
        harness.read()
        harness.send(ping_frame(generation=3))
        harness.read()
    finally:
        harness.close()
    for line in harness.raw_stdout.splitlines():
        frame = json.loads(line)
        assert isinstance(frame, dict)
        assert frame["kind"] in {"response", "error", "event"}
        assert "\x1b" not in line.decode("utf-8")
