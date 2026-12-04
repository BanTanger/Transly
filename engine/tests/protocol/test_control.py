"""Control-plane responsiveness, cancellation and the dispatch seam."""

from __future__ import annotations

import pytest

from support import (
    BlockingDispatcher,
    CapabilityUnavailable,
    FixedDispatcher,
    Harness,
    cancel_frame,
    hello_frame,
    id7,
    ping_frame,
    release_frame,
    run_frame,
    shutdown_frame,
)


def _handshake(harness: Harness) -> None:
    harness.send(hello_frame(generation=3))
    assert harness.read()["result"] == {"state": "ready"}


def test_ping_is_answered_while_dispatch_blocks() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3, job_generation=7, request_id=id7(21)))
        assert dispatcher.started.wait(1.0)
        harness.send(ping_frame(generation=3))
        assert harness.read(2.0)["result"] == {"state": "busy"}
        dispatcher.release.set()
        response = harness.read(2.0)
        assert response["kind"] == "response"
        unit = response["result"]
        assert unit["type"] == "unit_result"
        assert unit["request_id"] == id7(21)
        assert unit["generation"] == 7
        assert response["engine_generation"] == 3
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        dispatcher.release.set()
        harness.close()


def test_cancel_is_acknowledged_within_two_seconds_and_cancelled_result_is_never_success() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3, job_generation=7, job_id=id7(31)))
        assert dispatcher.started.wait(1.0)
        harness.send(cancel_frame(generation=3, job_generation=7, job_id=id7(31)))
        assert harness.read(2.0)["result"] == {"accepted": True}
        dispatcher.release.set()
        response = harness.read(2.0)
        assert response["kind"] == "error"
        assert response["error"] == {"code": "CAPTURE_CANCELLED", "retryable": False}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        dispatcher.release.set()
        harness.close()


def test_release_acknowledges_only_after_work_session_release() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3, job_generation=7))
        assert dispatcher.started.wait(1.0)
        harness.send(release_frame(generation=3, lease_id=id7(62)))
        with pytest.raises(AssertionError):
            harness.read(0.2)
        dispatcher.release.set()
        run_response = harness.read(2.0)
        assert run_response["kind"] == "error"
        assert run_response["error"]["code"] == "CAPTURE_CANCELLED"
        release_ack = harness.read(2.0)
        assert release_ack["result"] == {"accepted": True}
        assert dispatcher.release_ids == [id7(62)]
        harness.send(ping_frame(generation=3))
        assert harness.read(2.0)["result"] == {"state": "ready"}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        dispatcher.release.set()
        harness.close()


def test_run_after_release_is_not_ready() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(release_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        harness.send(run_frame(generation=3))
        error = harness.read(2.0)
        assert error["error"] == {"code": "ENGINE_NOT_READY", "retryable": True}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_missing_pipeline_capability_is_classified_never_fabricated() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        error = harness.read(2.0)
        assert error["kind"] == "error"
        assert error["error"] == {"code": "ENGINE_NOT_READY", "retryable": True}
        assert "result" not in error
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_capability_unavailable_from_dispatcher_is_retryable() -> None:
    dispatcher = FixedDispatcher(error=CapabilityUnavailable("not delivered"))
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        error = harness.read(2.0)
        assert error["error"] == {"code": "ENGINE_NOT_READY", "retryable": True}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_dispatcher_with_foreign_segment_id_is_not_success() -> None:
    dispatcher = FixedDispatcher(
        output={"segments": [{"segment_id": id7(99), "text": "translated"}]}
    )
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3))
        error = harness.read(2.0)
        assert error["kind"] == "error"
        assert error["error"] == {"code": "ENGINE_CRASHED", "retryable": True}
        assert "result" not in error
        assert "Traceback" not in harness.stderr.getvalue()
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_completed_run_is_replayed_for_same_request_id() -> None:
    dispatcher = FixedDispatcher(
        output={"segments": [{"segment_id": id7(11), "text": "translated"}]}
    )
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        frame = run_frame(generation=3, request_id=id7(21))
        harness.send(frame)
        first = harness.read(2.0)
        assert first["result"]["type"] == "unit_result"
        harness.send(frame)
        second = harness.read(2.0)
        assert second == first
        assert len(dispatcher.contexts) == 1
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_same_request_id_with_different_body_is_rejected() -> None:
    dispatcher = FixedDispatcher(
        output={"segments": [{"segment_id": id7(11), "text": "translated"}]}
    )
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        harness.send(run_frame(generation=3, request_id=id7(21)))
        harness.read(2.0)
        harness.send(run_frame(generation=3, request_id=id7(21), job_generation=8))
        error = harness.read(2.0)
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False}
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()


def test_cancel_unknown_job_is_idempotent() -> None:
    harness = Harness().start()
    try:
        _handshake(harness)
        harness.send(cancel_frame(generation=3, job_generation=99, job_id=id7(98)))
        assert harness.read(2.0)["result"] == {"accepted": True}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_duplicate_active_run_is_not_ready_without_executing_twice() -> None:
    dispatcher = BlockingDispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        frame = run_frame(generation=3, request_id=id7(21))
        harness.send(frame)
        assert dispatcher.started.wait(1.0)
        harness.send(frame)
        assert harness.read(2.0)["error"] == {
            "code": "ENGINE_NOT_READY",
            "retryable": True,
        }
        dispatcher.release.set()
        assert harness.read(2.0)["kind"] == "response"
        assert len(dispatcher.contexts) == 1
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        dispatcher.release.set()
        harness.close()


def test_non_translate_stage_uses_empty_payload_and_result() -> None:
    dispatcher = FixedDispatcher(output={})
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        unit = {
            "stage": "cleanup",
            "unit_key": "sha256:" + "0" * 64,
            "input_fingerprint": "sha256:" + "0" * 64,
            "execution_fingerprint": "sha256:" + "0" * 64,
            "payload": {},
        }
        harness.send(run_frame(generation=3, unit=unit))
        response = harness.read(2.0)
        assert response["kind"] == "response"
        assert response["result"]["stage"] == "cleanup"
        assert response["result"]["result"] == {}
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()


def test_unknown_stage_is_rejected_before_dispatch() -> None:
    dispatcher = FixedDispatcher(output={})
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        unit = {
            "stage": "seventh_pipeline",
            "unit_key": "sha256:" + "0" * 64,
            "input_fingerprint": "sha256:" + "0" * 64,
            "execution_fingerprint": "sha256:" + "0" * 64,
            "payload": {},
        }
        harness.send(run_frame(generation=3, unit=unit))
        error = harness.read(2.0)
        assert error["error"] == {"code": "PROTOCOL_MISMATCH", "retryable": False}
        assert dispatcher.contexts == []
        assert harness.join()
        assert harness.exit_code == 2
    finally:
        harness.close()
