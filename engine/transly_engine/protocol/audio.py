"""The audio data plane: binary-framed PCM over a macOS UDS / Windows named pipe.

The control plane stays on stdio JSONL; only audio (and, later, the subtitle-bar
``video_frame``) travels here, so model inference can never block the engine's
control read or ``ping``. The frozen little-endian header is shared with the
Rust ``transly_runtime::audio_transport`` module:

    payload_len:u32 | stream_id:u32 | frame_seq:u64 | pts_us:u64

The stdio ``engine.hello`` carries a one-time nonce; the data connection's first
frame echoes that nonce plus the engine generation, and an older generation is
rejected instead of being reused. Missing frames are detected by ``frame_seq``
gaps, never by assuming payload continuity.

On Windows the named-pipe listener is NOT VERIFIED: the bytes that travel the
pipe are identical, but the pipe handle I/O is the one real-capture gate this
build cannot prove, so :func:`AudioServer.bind` raises there.
"""

from __future__ import annotations

import os
import socket
import struct
import tempfile
from dataclasses import dataclass
from typing import Optional

__all__ = [
    "AUDIO_MAX_PAYLOAD",
    "HEADER_BYTES",
    "VIDEO_MAX_PAYLOAD",
    "AudioFrame",
    "AudioServer",
    "FrameError",
    "Handshake",
    "StreamId",
    "decode_frame",
    "decode_handshake",
    "encode_frame",
    "encode_handshake",
]

HEADER_BYTES = 24
AUDIO_MAX_PAYLOAD = 32_768
VIDEO_MAX_PAYLOAD = 262_144

_HEADER = struct.Struct("<IIQQ")
_HANDSHAKE_PREFIX = struct.Struct("<I")

#: stream_id values for the two delivered streams.
STREAM_AUDIO = 1
STREAM_VIDEO_FRAME = 2


class StreamId:
    """The two delivered streams; the id selects the payload ceiling."""

    Audio = STREAM_AUDIO
    VideoFrame = STREAM_VIDEO_FRAME

    @staticmethod
    def max_payload(stream_id: int) -> int:
        if stream_id == STREAM_AUDIO:
            return AUDIO_MAX_PAYLOAD
        if stream_id == STREAM_VIDEO_FRAME:
            return VIDEO_MAX_PAYLOAD
        raise FrameError("unknown stream id")


class FrameError(ValueError):
    """A frame decode failure."""


@dataclass(frozen=True, slots=True)
class AudioFrame:
    """One frame with its frozen header fields."""

    stream_id: int
    frame_seq: int
    pts_us: int
    payload: bytes

    def __post_init__(self) -> None:
        if self.stream_id not in (STREAM_AUDIO, STREAM_VIDEO_FRAME):
            raise FrameError("unknown stream id")
        if len(self.payload) > StreamId.max_payload(self.stream_id):
            raise FrameError("payload too large")


@dataclass(frozen=True, slots=True)
class Handshake:
    """The one-time nonce + engine generation a connection must prove."""

    nonce: str
    generation: int


def encode_frame(frame: AudioFrame) -> bytes:
    header = _HEADER.pack(len(frame.payload), frame.stream_id, frame.frame_seq, frame.pts_us)
    return header + frame.payload


def decode_frame(data: bytes) -> AudioFrame:
    if len(data) < HEADER_BYTES:
        raise FrameError("truncated")
    payload_len, stream_id, frame_seq, pts_us = _HEADER.unpack(data[:HEADER_BYTES])
    if stream_id not in (STREAM_AUDIO, STREAM_VIDEO_FRAME):
        raise FrameError("unknown stream id")
    if payload_len > StreamId.max_payload(stream_id):
        raise FrameError("payload too large")
    if len(data) < HEADER_BYTES + payload_len:
        raise FrameError("truncated")
    payload = data[HEADER_BYTES : HEADER_BYTES + payload_len]
    return AudioFrame(stream_id=stream_id, frame_seq=frame_seq, pts_us=pts_us, payload=payload)


def encode_handshake(nonce: str, generation: int) -> bytes:
    encoded_nonce = nonce.encode("utf-8")
    return _HANDSHAKE_PREFIX.pack(len(encoded_nonce)) + encoded_nonce + struct.pack("<I", generation)


def decode_handshake(data: bytes) -> Optional[Handshake]:
    if len(data) < 8:
        return None
    (nonce_len,) = _HANDSHAKE_PREFIX.unpack(data[:4])
    if len(data) < 4 + nonce_len + 4:
        return None
    nonce = data[4 : 4 + nonce_len].decode("utf-8")
    (generation,) = struct.unpack("<I", data[4 + nonce_len : 4 + nonce_len + 4])
    return Handshake(nonce=nonce, generation=generation)


class AudioServer:
    """Listen on one UDS endpoint, accept one connection, verify the handshake.

    The socket directory is 0700 and the socket file 0600, and the path is a
    UTF-8 string shorter than 100 bytes, per the desktop-integration contract.
    """

    def __init__(self, endpoint: str) -> None:
        if os.name == "nt":
            raise NotImplementedError("named-pipe audio server is NOT VERIFIED")
        if len(endpoint.encode("utf-8")) >= 100:
            raise ValueError("endpoint path must be under 100 UTF-8 bytes")
        self._endpoint = endpoint
        self._listener: Optional[socket.socket] = None
        self._connection: Optional[socket.socket] = None

    def bind(self) -> "AudioServer":
        parent = os.path.dirname(self._endpoint) or tempfile.gettempdir()
        os.makedirs(parent, mode=0o700, exist_ok=True)
        for stale in (self._endpoint,):
            if os.path.exists(stale):
                os.unlink(stale)
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(self._endpoint)
        os.chmod(self._endpoint, 0o600)
        listener.listen(1)
        self._listener = listener
        return self

    def accept(self) -> None:
        if self._listener is None:
            raise FrameError("not bound")
        connection, _ = self._listener.accept()
        self._connection = connection

    def expect_handshake(self, expected: Handshake) -> None:
        connection = self._require_connection()
        received = self._read_handshake(connection)
        connection.sendall(encode_handshake(received.nonce, received.generation))
        if received.nonce != expected.nonce:
            raise FrameError("nonce mismatch")
        if received.generation != expected.generation:
            raise FrameError("generation mismatch")

    def recv_frame(self) -> AudioFrame:
        connection = self._require_connection()
        header = _recv_exact(connection, HEADER_BYTES)
        payload_len, stream_id, frame_seq, pts_us = _HEADER.unpack(header)
        if stream_id not in (STREAM_AUDIO, STREAM_VIDEO_FRAME):
            raise FrameError("unknown stream id")
        if payload_len > StreamId.max_payload(stream_id):
            raise FrameError("payload too large")
        payload = _recv_exact(connection, payload_len)
        return AudioFrame(stream_id=stream_id, frame_seq=frame_seq, pts_us=pts_us, payload=payload)

    def close(self) -> None:
        for sock in (self._connection, self._listener):
            if sock is not None:
                sock.close()
        self._connection = None
        self._listener = None
        if os.name != "nt" and os.path.exists(self._endpoint):
            os.unlink(self._endpoint)

    def _require_connection(self) -> socket.socket:
        if self._connection is None:
            raise FrameError("no connection")
        return self._connection

    @staticmethod
    def _read_handshake(connection: socket.socket) -> Handshake:
        length = _recv_exact(connection, 4)
        (nonce_len,) = _HANDSHAKE_PREFIX.unpack(length)
        if nonce_len > 4096:
            raise FrameError("handshake nonce too long")
        nonce = _recv_exact(connection, nonce_len).decode("utf-8")
        (generation,) = struct.unpack("<I", _recv_exact(connection, 4))
        return Handshake(nonce=nonce, generation=generation)


def _recv_exact(connection: socket.socket, size: int) -> bytes:
    chunks: list[bytes] = []
    remaining = size
    while remaining > 0:
        chunk = connection.recv(remaining)
        if not chunk:
            raise FrameError("truncated")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)
