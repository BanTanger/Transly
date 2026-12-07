"""Deterministic protocol harness for T03.

A real socket pair stands in for Rust's child pipes, so blocking, cancellation
and EOF are exercised against the production control loop rather than a mock.
"""

from __future__ import annotations

import io
import json
import select
import socket
import threading
from typing import Any

from transly_engine.protocol.errors import CapabilityUnavailable
from transly_engine.protocol.frames import MAX_FRAME_BYTES
from transly_engine.protocol.server import build_server

DIGEST = "sha256:" + "0" * 64


def id7(value: int) -> str:
    """A canonical UUIDv7 string for fixtures (version 7, RFC 4122 variant)."""
    return f"019ba100-0000-7000-8000-{value:012x}"


def options(**overrides: Any) -> dict[str, Any]:
    value: dict[str, Any] = {
        "allow_stale_user": False,
        "bilingual": False,
        "keyword_rules_version": "1",
        "output_format": "srt",
        "pipeline_schema_version": 1,
        "polish": False,
        "provider_profile_id": None,
        "quality": "standard",
        "rerun_nonce": None,
        "selected_segment_ids": [],
        "source_lang": None,
        "target_lang": "zh-Hans",
    }
    value.update(overrides)
    return value


def translate_unit(segment_ids: tuple[str, ...] = (id7(11),)) -> dict[str, Any]:
    return {
        "stage": "translate",
        "unit_key": DIGEST,
        "input_fingerprint": DIGEST,
        "execution_fingerprint": DIGEST,
        "payload": {
            "segments": [
                {
                    "segment_id": segment_id,
                    "source_text": "こんにちは",
                    "source_lang": "ja",
                    "source_revision": 1,
                }
                for segment_id in segment_ids
            ]
        },
    }


def hello_frame(
    *,
    generation: int = 3,
    nonce: str | None = None,
    protocol_version: int = 1,
    request_id: str | None = None,
    data_endpoint: str = "stdio",
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(1),
        "engine_generation": generation,
        "method": "engine.hello",
        "params": {
            "protocol_version": protocol_version,
            "session_nonce": nonce or id7(2),
            "engine_generation": generation,
            "data_endpoint": data_endpoint,
        },
    }


def ping_frame(*, generation: int = 3, request_id: str | None = None) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(3),
        "engine_generation": generation,
        "method": "engine.ping",
        "params": {},
    }


def run_frame(
    *,
    generation: int = 3,
    job_generation: int = 7,
    request_id: str | None = None,
    job_id: str | None = None,
    segment_ids: tuple[str, ...] = (id7(11),),
    input_refs: list[dict[str, Any]] | None = None,
    options_value: dict[str, Any] | None = None,
    unit: dict[str, Any] | None = None,
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(21),
        "engine_generation": generation,
        "method": "engine.run",
        "params": {
            "job_id": job_id or id7(31),
            "generation": job_generation,
            "input_refs": input_refs
            if input_refs is not None
            else [{"type": "document", "document_id": id7(41)}],
            "options": options_value if options_value is not None else options(),
            "unit": unit if unit is not None else translate_unit(segment_ids),
        },
    }


def cancel_frame(
    *,
    generation: int = 3,
    job_generation: int = 7,
    job_id: str | None = None,
    request_id: str | None = None,
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(51),
        "engine_generation": generation,
        "method": "engine.cancel",
        "params": {"job_id": job_id or id7(31), "generation": job_generation},
    }


def release_frame(
    *,
    generation: int = 3,
    lease_id: str | None = None,
    request_id: str | None = None,
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(61),
        "engine_generation": generation,
        "method": "engine.release_gpu",
        "params": {
            "lease_id": lease_id or id7(62),
            "engine_generation": generation,
        },
    }


def shutdown_frame(
    *,
    generation: int = 3,
    deadline_ms: int = 3000,
    request_id: str | None = None,
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "request",
        "request_id": request_id or id7(71),
        "engine_generation": generation,
        "method": "engine.shutdown",
        "params": {"deadline_ms": deadline_ms},
    }


class BlockingDispatcher:
    """Blocks inside ``dispatch`` until the test releases it.

    Proves ``ping`` and ``cancel`` are answered on the control thread while a
    native compute call is stuck, and that EOF/shutdown stay bounded.
    """

    def __init__(self) -> None:
        self.started = threading.Event()
        self.release = threading.Event()
        self.contexts: list[Any] = []
        self.release_ids: list[str] = []
        self.closed = threading.Event()

    def dispatch(self, context: Any) -> dict[str, Any]:
        self.contexts.append(context)
        self.started.set()
        self.release.wait(10.0)
        return {
            "segments": [
                {"segment_id": segment["segment_id"], "text": "translated"}
                for segment in context.payload["segments"]
            ]
        }

    def release_gpu(self, lease_id: str) -> None:
        self.release_ids.append(lease_id)

    def close(self) -> None:
        self.closed.set()


class FixedDispatcher:
    """Returns or raises a fixed result; records every context."""

    def __init__(
        self,
        output: Any = None,
        error: BaseException | None = None,
    ) -> None:
        self.output = output if output is not None else {"segments": []}
        self.error = error
        self.contexts: list[Any] = []
        self.release_ids: list[str] = []

    def dispatch(self, context: Any) -> Any:
        self.contexts.append(context)
        if self.error is not None:
            raise self.error
        return self.output

    def release_gpu(self, lease_id: str) -> None:
        self.release_ids.append(lease_id)

    def close(self) -> None:
        return None


class Harness:
    """Run the real server against a socket pair and exchange frames."""

    def __init__(self, dispatcher: Any = None, *, stderr: io.StringIO | None = None) -> None:
        self._engine_sock, self._client_sock = socket.socketpair()
        self._engine_in = self._engine_sock.makefile("rb", buffering=0)
        self._engine_out = self._engine_sock.makefile("wb")
        self._client_reader = self._client_sock.makefile("rb", buffering=0)
        self.stderr = stderr if stderr is not None else io.StringIO()
        self.server = build_server(
            dispatcher,
            stdin=self._engine_in,
            stdout=self._engine_out,
            stderr=self.stderr,
        )
        self.exit_code: int | None = None
        self._thread = threading.Thread(target=self._run, daemon=True)
        self.raw_stdout = bytearray()

    def _run(self) -> None:
        self.exit_code = self.server.run()

    def start(self) -> "Harness":
        self._thread.start()
        return self

    def send(self, frame: dict[str, Any]) -> None:
        self._client_sock.sendall(
            json.dumps(frame, ensure_ascii=False).encode("utf-8") + b"\n"
        )

    def send_raw(self, payload: bytes) -> None:
        self._client_sock.sendall(payload + b"\n")

    def send_partial(self, payload: bytes) -> None:
        """Write bytes without the framing LF, as a peer that dies mid-frame."""
        self._client_sock.sendall(payload)
    def read(self, timeout: float = 2.0) -> dict[str, Any]:
        ready, _, _ = select.select([self._client_sock], [], [], timeout)
        if not ready:
            raise AssertionError("timed out waiting for an engine frame")
        line = self._client_reader.readline()
        if not line:
            raise AssertionError("engine closed stdout")
        self.raw_stdout.extend(line)
        return json.loads(line)

    def close_input(self) -> None:
        self._client_sock.shutdown(socket.SHUT_WR)

    def join(self, timeout: float = 3.5) -> bool:
        self._thread.join(timeout)
        return not self._thread.is_alive()

    def close(self) -> None:
        try:
            self.close_input()
        except OSError:
            pass
        try:
            self.join(3.5)
            self.server.wait_closed(1.0)
        except RuntimeError:
            pass
        for stream in (self._engine_in, self._engine_out, self._client_reader):
            try:
                stream.close()
            except Exception:
                pass
        for sock in (self._engine_sock, self._client_sock):
            try:
                sock.close()
            except Exception:
                pass


__all__ = [
    "BlockingDispatcher",
    "CapabilityUnavailable",
    "FixedDispatcher",
    "Harness",
    "MAX_FRAME_BYTES",
    "cancel_frame",
    "hello_frame",
    "id7",
    "options",
    "ping_frame",
    "release_frame",
    "run_frame",
    "shutdown_frame",
    "translate_unit",
]
