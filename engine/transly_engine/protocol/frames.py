"""JSONL frame transport: one UTF-8 JSON object plus LF, at most 1 MiB.

The reader never lets a malformed or oversized line take the control loop down,
and the writer is the only path to stdout. Response and error builders use the
frozen ``crates/core/src/ipc.rs`` field names.
"""

from __future__ import annotations

import json
import re
import threading
from typing import Any, BinaryIO, Callable, Mapping

from .errors import ProtocolFault, TransportCode

MAX_FRAME_BYTES = 1 << 20
"""Maximum frame payload in bytes, excluding the trailing LF."""

UNKNOWN_REQUEST_ID = "00000000-0000-7000-8000-000000000000"
"""Canonical UUIDv7 used only when a malformed frame carries no usable request id."""

_ID_PATTERN = re.compile(
    r"^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"
)
_MAX_UINT32 = 0xFFFFFFFF
_DRAIN_CHUNK = 64 * 1024


def safe_request_id(value: object) -> str:
    """Echo a request id only when it can appear in a frozen error frame."""
    if isinstance(value, str) and _ID_PATTERN.fullmatch(value):
        return value
    return UNKNOWN_REQUEST_ID


def safe_generation(value: object, fallback: int = 0) -> int:
    """Coerce a frame generation to a u32 without accepting bools or floats."""
    if isinstance(value, bool) or not isinstance(value, int):
        return fallback
    if 0 <= value <= _MAX_UINT32:
        return value
    return fallback


def _reject_constant(value: str) -> None:
    raise ValueError(f"non-finite JSON number {value!r} is not allowed")


def _object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def decode_frame(payload: bytes) -> dict[str, Any]:
    """Decode one frame payload, rejecting invalid UTF-8, duplicate keys and non-finite numbers."""
    try:
        text = payload.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ProtocolFault(TransportCode.PROTOCOL_MISMATCH) from exc
    try:
        frame = json.loads(
            text,
            object_pairs_hook=_object_pairs,
            parse_constant=_reject_constant,
        )
    except (ValueError, json.JSONDecodeError) as exc:
        raise ProtocolFault(TransportCode.PROTOCOL_MISMATCH) from exc
    if not isinstance(frame, dict):
        raise ProtocolFault(TransportCode.PROTOCOL_MISMATCH)
    return frame


def encode_frame(frame: Mapping[str, Any], max_bytes: int = MAX_FRAME_BYTES) -> bytes:
    """Encode one frame, raising ``IPC_FRAME_TOO_LARGE`` past the transport budget."""
    try:
        text = json.dumps(
            frame,
            ensure_ascii=False,
            separators=(",", ":"),
            allow_nan=False,
        )
    except (TypeError, ValueError) as exc:
        raise ProtocolFault(TransportCode.IPC_FRAME_TOO_LARGE) from exc
    data = text.encode("utf-8")
    if len(data) > max_bytes:
        raise ProtocolFault(TransportCode.IPC_FRAME_TOO_LARGE)
    return data + b"\n"


class FrameReader:
    """Read one newline-delimited frame at a time from a binary stream."""

    def __init__(self, stream: BinaryIO, max_bytes: int = MAX_FRAME_BYTES) -> None:
        if max_bytes < 1:
            raise ValueError("max_bytes must be positive")
        self._stream = stream
        self._max_bytes = max_bytes

    def read(self) -> dict[str, Any] | None:
        """Return the next frame, or ``None`` at EOF.

        Raises :class:`ProtocolFault` with ``PROTOCOL_MISMATCH`` for malformed
        lines and for a line truncated by EOF without its LF, and
        ``IPC_FRAME_TOO_LARGE`` for oversized ones. The faults are not fatal:
        the control loop discards the frame and keeps serving. Only EOF at a
        frame boundary returns ``None``.
        """
        payload = self._read_payload()
        if payload is None:
            return None
        if payload.endswith(b"\r"):
            payload = payload[:-1]
        if len(payload) > self._max_bytes:
            raise ProtocolFault(TransportCode.IPC_FRAME_TOO_LARGE)
        return decode_frame(payload)

    def _read_payload(self) -> bytes | None:
        buffer = bytearray()
        limit = self._max_bytes + 2  # room for one LF and one CR
        while True:
            remaining = limit - len(buffer)
            if remaining <= 0:
                self._discard_line()
                return bytes(buffer)
            chunk = self._stream.readline(remaining)
            if not chunk:
                if not buffer:
                    return None
                # The peer closed before the framing LF: never decode a
                # truncated line as a frame.
                raise ProtocolFault(TransportCode.PROTOCOL_MISMATCH)
            buffer.extend(chunk)
            if chunk.endswith(b"\n"):
                return bytes(buffer[:-1])

    def _discard_line(self) -> None:
        while True:
            chunk = self._stream.readline(_DRAIN_CHUNK)
            if not chunk or chunk.endswith(b"\n"):
                return


class FrameWriter:
    """Serialize outbound frames; the single writer for stdout."""

    def __init__(
        self,
        stream: BinaryIO,
        *,
        max_bytes: int = MAX_FRAME_BYTES,
        validate_frame: Callable[[Mapping[str, Any]], None] | None = None,
    ) -> None:
        self._stream = stream
        self._max_bytes = max_bytes
        self._validate_frame = validate_frame
        self._lock = threading.Lock()

    def write(self, frame: Mapping[str, Any]) -> None:
        if self._validate_frame is not None:
            self._validate_frame(frame)
        data = encode_frame(frame, self._max_bytes)
        with self._lock:
            self._stream.write(data)
            self._stream.flush()

    def close(self, timeout: float = 1.0) -> None:
        """Flush without letting a stalled peer block process exit forever."""
        if not self._lock.acquire(timeout=timeout):
            return
        try:
            self._stream.flush()
        except (OSError, ValueError):
            pass
        finally:
            self._lock.release()


def state_response(request_id: str, engine_generation: int, state: str) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "response",
        "request_id": safe_request_id(request_id),
        "engine_generation": safe_generation(engine_generation),
        "result": {"state": state},
    }


def accepted_response(request_id: str, engine_generation: int) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "response",
        "request_id": safe_request_id(request_id),
        "engine_generation": safe_generation(engine_generation),
        "result": {"accepted": True},
    }


def unit_response(
    request_id: str,
    engine_generation: int,
    unit_result: Mapping[str, Any],
) -> dict[str, Any]:
    return {
        "v": 1,
        "kind": "response",
        "request_id": safe_request_id(request_id),
        "engine_generation": safe_generation(engine_generation),
        "result": unit_result,
    }


def error_frame(
    request_id: str | None,
    engine_generation: int | None,
    code: TransportCode,
    retryable: bool,
    *,
    domain_code: str | None = None,
    component: str | None = None,
) -> dict[str, Any]:
    error: dict[str, Any] = {
        "code": code.value,
        "retryable": retryable,
        "domain_code": domain_code,
        # Always present: the Rust contract requires the key and reads ``null``
        # as "no single component", never as "field absent".
        "component": component,
    }
    return {
        "v": 1,
        "kind": "error",
        "request_id": safe_request_id(request_id),
        "engine_generation": safe_generation(engine_generation),
        "error": error,
    }
