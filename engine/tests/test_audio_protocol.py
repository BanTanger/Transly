"""Tests for the frozen audio data-plane frame format and handshake.

The golden bytes below are the exact little-endian encoding the Rust
``transly_runtime::audio_transport::frame`` module produces for the same frame;
they pin the two implementations together without a live socket.
"""

from __future__ import annotations

import os
import socket

from transly_engine.protocol.audio import (
    AUDIO_MAX_PAYLOAD,
    HEADER_BYTES,
    AudioFrame,
    AudioServer,
    FrameError,
    Handshake,
    StreamId,
    decode_frame,
    decode_handshake,
    encode_frame,
    encode_handshake,
)


def test_header_golden_bytes_match_rust() -> None:
    frame = AudioFrame(stream_id=StreamId.Audio, frame_seq=7, pts_us=140_000, payload=b"\xaa" * 640)
    encoded = encode_frame(frame)
    # payload_len=640 (0x280 LE), stream_id=1, frame_seq=7, pts_us=140000 (0x222e0 LE)
    assert encoded[:HEADER_BYTES] == (
        b"\x80\x02\x00\x00"
        b"\x01\x00\x00\x00"
        b"\x07\x00\x00\x00\x00\x00\x00\x00"
        b"\xe0\x22\x02\x00\x00\x00\x00\x00"
    )
    assert len(encoded) == HEADER_BYTES + 640


def test_frame_round_trips() -> None:
    frame = AudioFrame(stream_id=StreamId.Audio, frame_seq=3, pts_us=60_000, payload=b"pcm" * 160)
    assert decode_frame(encode_frame(frame)) == frame


def test_rejects_oversized_audio_payload() -> None:
    # Craft the bytes directly: the AudioFrame constructor itself refuses an
    # oversized payload, so the decoder's own guard is what this pins.
    header = (
        (AUDIO_MAX_PAYLOAD + 1).to_bytes(4, "little")
        + (1).to_bytes(4, "little")
        + (0).to_bytes(16, "little")
    )
    try:
        decode_frame(header + b"\x00" * (AUDIO_MAX_PAYLOAD + 1))
        raise AssertionError("expected FrameError")
    except FrameError as error:
        assert "large" in str(error)


def test_rejects_unknown_stream() -> None:
    header = b"\x00\x00\x00\x00" + (99).to_bytes(4, "little") + b"\x00" * 16
    try:
        decode_frame(header)
        raise AssertionError("expected FrameError")
    except FrameError as error:
        assert "stream" in str(error)


def test_handshake_round_trips() -> None:
    data = encode_handshake("one-time-nonce", 5)
    assert decode_handshake(data) == Handshake(nonce="one-time-nonce", generation=5)


def test_server_round_trips_pcm_over_a_socket() -> None:
    directory = os.path.join(os.environ.get("TMPDIR", "/tmp"), f"transly-t20-py-{os.getpid()}")
    os.makedirs(directory, mode=0o700, exist_ok=True)
    endpoint = os.path.join(directory, "engine.sock")
    server = AudioServer(endpoint).bind()
    try:
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        client.connect(endpoint)
        server.accept()
        # The client proves the handshake before streaming any PCM.
        client.sendall(encode_handshake("nonce", 2))
        server.expect_handshake(Handshake(nonce="nonce", generation=2))

        frame = AudioFrame(stream_id=StreamId.Audio, frame_seq=0, pts_us=0, payload=b"\x11" * 640)
        client.sendall(encode_frame(frame))
        assert server.recv_frame() == frame
        client.close()
    finally:
        server.close()
