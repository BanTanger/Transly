"""Worker surface for OCR input and detector failures (#120, #128).

The registry-level test (``test_ocr_registry.py``) proves the OCR handlers raise
``CapabilityFailure("IMG_UNSUPPORTED_FORMAT", retryable=False)``. This module
proves what the protocol worker does with that rejection end to end: the real
OCR handler's ``CapabilityFailure`` crosses the boundary as a deterministic
``ENGINE_NOT_READY`` carrying ``IMG_UNSUPPORTED_FORMAT``, while a truly
unclassified dispatcher exception still collapses to the retryable
``ENGINE_CRASHED``.

The protocol harness lives in ``tests/protocol/support.py``; import it directly
rather than duplicating the socket-pair control loop.
"""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

from transly_engine.ocr.errors import DetectorInferenceError
from transly_engine.ocr.fixtures import configure_test_fixtures
from transly_engine.pipelines.dispatch import build_dispatcher

_PROTOCOL_TESTS = Path(__file__).resolve().parents[1] / "protocol"
sys.path.insert(0, str(_PROTOCOL_TESTS))

from support import (  # noqa: E402
    DIGEST,
    FixedDispatcher,
    Harness,
    hello_frame,
    id7,
    options,
    run_frame,
    shutdown_frame,
)


@pytest.fixture(autouse=True)
def _reset_fixtures(monkeypatch):
    configure_test_fixtures(None)
    monkeypatch.delenv("TRANSLY_MODEL_ASSETS", raising=False)
    monkeypatch.delenv("TRANSLY_WORKSPACE", raising=False)
    yield
    configure_test_fixtures(None)


def _handshake(harness: Harness) -> None:
    harness.send(hello_frame(generation=3))
    assert harness.read()["result"] == {"state": "ready"}


def _ocr_run(harness: Harness, image_path: str, stage: str = "ocr") -> dict:
    harness.send(
        run_frame(
            generation=3,
            input_refs=[{"type": "asset", "asset_id": id7(41)}],
            options_value={**options(), "output_format": "none"},
            unit={
                "unit_key": DIGEST,
                "input_fingerprint": DIGEST,
                "execution_fingerprint": DIGEST,
                "stage": stage,
                "payload": {"image_path": image_path},
            },
        )
    )
    return harness.read(2.0)


def _shutdown(harness: Harness) -> None:
    harness.send(shutdown_frame(generation=3))
    assert harness.read(2.0)["result"] == {"accepted": True}
    assert harness.join()


def test_unclassified_dispatcher_exception_is_still_engine_crashed():
    """An exception no handler classifies must still collapse to ENGINE_CRASHED."""

    dispatcher = FixedDispatcher(error=ValueError("unhandled adapter failure"))
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        error = _ocr_run(harness, "/unused")
        assert error["kind"] == "error"
        assert error["error"] == {
            "code": "ENGINE_CRASHED",
            "retryable": True,
            "domain_code": None,
            "component": None,
        }
        _shutdown(harness)
    finally:
        harness.close()


def test_undecodable_page_reaches_the_worker_as_a_classified_rejection(
    monkeypatch, tmp_path
):
    """The OCR handler's IMG_UNSUPPORTED_FORMAT rejection is never ENGINE_CRASHED."""

    page = tmp_path / "page.avif"
    page.write_bytes(b"this is not a decodable image")
    monkeypatch.setenv("TRANSLY_MODEL_ASSETS", str(tmp_path))

    dispatcher = build_dispatcher()
    harness = Harness(dispatcher).start()
    try:
        _handshake(harness)
        error = _ocr_run(harness, str(page))
        assert error["kind"] == "error"
        assert error["error"] == {
            "code": "ENGINE_NOT_READY",
            "retryable": False,
            "domain_code": "IMG_UNSUPPORTED_FORMAT",
            "component": None,
        }
        assert "result" not in error
        _shutdown(harness)
    finally:
        harness.close()


def test_detect_text_inference_failure_reaches_the_worker_without_retry(monkeypatch):
    def refuse(*args, **kwargs):
        raise DetectorInferenceError("invalid detector mask")

    monkeypatch.setattr("transly_engine.pipelines.registrations.ocr.run_detect_text", refuse)
    harness = Harness(build_dispatcher()).start()
    try:
        _handshake(harness)
        frame = _ocr_run(harness, "/page.avif", stage="detect_text")
        assert frame["kind"] == "error"
        assert frame["error"] == {
            "code": "ENGINE_NOT_READY",
            "retryable": False,
            "domain_code": "IMG_INFERENCE_FAILED",
            "component": None,
        }
        _shutdown(harness)
    finally:
        harness.close()
