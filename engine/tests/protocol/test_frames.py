"""Frame transport: 1 MiB budget, UTF-8 JSONL and hostile input."""

from __future__ import annotations

import io

import pytest

from transly_engine.protocol.errors import ProtocolFault, TransportCode
from transly_engine.protocol.frames import (
    MAX_FRAME_BYTES,
    UNKNOWN_REQUEST_ID,
    FrameReader,
    FrameWriter,
    decode_frame,
    encode_frame,
    safe_generation,
    safe_request_id,
)


def _reader(payload: bytes) -> FrameReader:
    return FrameReader(io.BytesIO(payload))


def test_reader_returns_each_frame_then_eof() -> None:
    reader = _reader(b'{"a":1}\n{"b":2}\n')
    assert reader.read() == {"a": 1}
    assert reader.read() == {"b": 2}
    assert reader.read() is None


def test_reader_accepts_crlf_framing() -> None:
    reader = _reader(b'{"a":1}\r\n{"b":2}\r\n')
    assert reader.read() == {"a": 1}
    assert reader.read() == {"b": 2}
    assert reader.read() is None


def test_reader_returns_none_only_at_a_frame_boundary() -> None:
    assert _reader(b"").read() is None
    reader = _reader(b'{"a":1}\n')
    assert reader.read() == {"a": 1}
    assert reader.read() is None


def test_reader_rejects_frame_truncated_by_eof_without_lf() -> None:
    reader = _reader(b'{"a":1}')
    with pytest.raises(ProtocolFault) as fault:
        reader.read()
    assert fault.value.code is TransportCode.PROTOCOL_MISMATCH
    assert fault.value.fatal is False
    assert reader.read() is None


def test_reader_rejects_truncated_last_frame_after_a_complete_one() -> None:
    reader = _reader(b'{"a":1}\n{"b":2}')
    assert reader.read() == {"a": 1}
    with pytest.raises(ProtocolFault) as fault:
        reader.read()
    assert fault.value.code is TransportCode.PROTOCOL_MISMATCH


def test_reader_rejects_blank_line() -> None:
    with pytest.raises(ProtocolFault) as fault:
        _reader(b"\n").read()
    assert fault.value.code is TransportCode.PROTOCOL_MISMATCH


def test_reader_rejects_duplicate_keys() -> None:
    with pytest.raises(ProtocolFault) as fault:
        _reader(b'{"a":1,"a":2}\n').read()
    assert fault.value.code is TransportCode.PROTOCOL_MISMATCH


def test_reader_rejects_nan_and_infinity() -> None:
    for payload in (b'{"a":NaN}\n', b'{"a":Infinity}\n', b'{"a":-Infinity}\n'):
        with pytest.raises(ProtocolFault) as fault:
            _reader(payload).read()
        assert fault.value.code is TransportCode.PROTOCOL_MISMATCH


def test_reader_rejects_non_object_and_invalid_utf8() -> None:
    with pytest.raises(ProtocolFault):
        _reader(b"[1,2]\n").read()
    with pytest.raises(ProtocolFault):
        _reader(b'{"a":"\xff"}\n').read()


def test_reader_accepts_exact_budget_and_rejects_one_more_byte() -> None:
    exact = b'{"pad":"' + b"a" * (MAX_FRAME_BYTES - 10) + b'"}'
    assert len(exact) == MAX_FRAME_BYTES
    assert _reader(exact + b"\n").read() == {"pad": "a" * (MAX_FRAME_BYTES - 10)}

    oversized = b'{"pad":"' + b"a" * (MAX_FRAME_BYTES - 9) + b'"}'
    assert len(oversized) == MAX_FRAME_BYTES + 1
    stream = io.BytesIO(oversized + b'\n{"ok":true}\n')
    reader = FrameReader(stream)
    with pytest.raises(ProtocolFault) as fault:
        reader.read()
    assert fault.value.code is TransportCode.IPC_FRAME_TOO_LARGE
    assert fault.value.fatal is False
    assert reader.read() == {"ok": True}


def test_writer_round_trips_and_enforces_budget() -> None:
    stream = io.BytesIO()
    writer = FrameWriter(stream)
    writer.write({"v": 1, "kind": "response"})
    assert stream.getvalue() == b'{"v":1,"kind":"response"}\n'

    with pytest.raises(ProtocolFault):
        encode_frame({"pad": "a" * MAX_FRAME_BYTES})


def test_writer_validation_hook_sees_every_frame() -> None:
    seen: list[object] = []
    writer = FrameWriter(io.BytesIO(), validate_frame=seen.append)
    writer.write({"v": 1})
    assert seen == [{"v": 1}]


def test_safe_request_id_never_echoes_foreign_values() -> None:
    assert safe_request_id("019ba100-0000-7000-8000-000000000001").startswith("019ba100")
    for value in (None, 1, True, "not-a-uuid", "019ba100-0000-4000-8000-000000000001"):
        assert safe_request_id(value) == UNKNOWN_REQUEST_ID


def test_safe_generation_rejects_bools_and_out_of_range() -> None:
    assert safe_generation(3) == 3
    assert safe_generation(0) == 0
    assert safe_generation(True, 7) == 7
    assert safe_generation(-1, 7) == 7
    assert safe_generation(2**32, 7) == 7
    assert safe_generation("3", 7) == 7
    assert safe_generation(None, 7) == 7


def test_decode_frame_rejects_trailing_garbage() -> None:
    with pytest.raises(ProtocolFault):
        decode_frame(b'{"a":1} trailing')
