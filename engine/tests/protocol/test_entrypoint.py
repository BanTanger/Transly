"""Real process entrypoint: cwd independence, EOF exit and bounded frames."""

from __future__ import annotations

import json
import os
import re
import select
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest

import transly_engine.protocol.server as server_module
from support import MAX_FRAME_BYTES, hello_frame, ping_frame, shutdown_frame

REPO_ROOT = Path(__file__).resolve().parents[3]
ENGINE_DIR = REPO_ROOT / "engine"
ENTRY = ENGINE_DIR / "entry.py"
_STDERR = re.compile(r"^transly-engine (info|warn|error) [a-z_]{1,32}$")


class _PipeReader:
    """Read newline frames without buffering ahead past one frame."""

    def __init__(self, stream: Any) -> None:
        self._stream = stream
        self._buffer = bytearray()

    def read(self, timeout: float = 2.0) -> dict[str, Any]:
        while b"\n" not in self._buffer:
            ready, _, _ = select.select([self._stream], [], [], timeout)
            if not ready:
                raise AssertionError("timed out waiting for an engine frame")
            chunk = os.read(self._stream.fileno(), 65536)
            if not chunk:
                raise AssertionError("engine closed stdout")
            self._buffer.extend(chunk)
        line, _, rest = self._buffer.partition(b"\n")
        self._buffer = bytearray(rest)
        return json.loads(line)

    def drain_eof(self, timeout: float = 2.0) -> bytes:
        """Return any remaining bytes after process exit (raw, no framing)."""
        ready, _, _ = select.select([self._stream], [], [], timeout)
        if not ready:
            return b""
        return os.read(self._stream.fileno(), 1 << 20)


def _spawn(cwd: Path) -> subprocess.Popen[bytes]:
    env = dict(os.environ)
    env["PYTHONPATH"] = str(ENGINE_DIR)
    return subprocess.Popen(
        [sys.executable, str(ENTRY)],
        cwd=str(cwd),
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def _send(proc: subprocess.Popen[bytes], frame: dict[str, Any]) -> None:
    assert proc.stdin is not None
    proc.stdin.write(json.dumps(frame, ensure_ascii=False).encode("utf-8") + b"\n")
    proc.stdin.flush()


def _finish(proc: subprocess.Popen[bytes]) -> tuple[int, bytes, bytes]:
    assert proc.stdin is not None
    proc.stdin.close()
    try:
        code = proc.wait(timeout=3.5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=2.0)
        raise AssertionError("engine did not exit within 3.5s after stdin EOF")
    assert proc.stdout is not None and proc.stderr is not None
    return code, proc.stdout.read(), proc.stderr.read()


def _assert_stderr(stderr: bytes) -> None:
    text = stderr.decode("utf-8")
    for line in text.splitlines():
        assert _STDERR.fullmatch(line), line
    assert "Traceback" not in text
    assert "secret" not in text


def test_entrypoint_from_engine_cwd_handshakes_and_exits_on_eof() -> None:
    proc = _spawn(ENGINE_DIR)
    try:
        _send(proc, hello_frame(generation=3))
        reader = _PipeReader(proc.stdout)
        assert reader.read()["result"] == {"state": "ready"}
        _send(proc, ping_frame(generation=3))
        assert reader.read()["result"] == {"state": "ready"}
        code, remaining, stderr = _finish(proc)
        assert code == 0
        assert remaining == b""
        _assert_stderr(stderr)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2.0)


def test_entrypoint_from_repo_root_handshakes() -> None:
    proc = _spawn(REPO_ROOT)
    try:
        _send(proc, hello_frame(generation=4))
        reader = _PipeReader(proc.stdout)
        assert reader.read()["result"] == {"state": "ready"}
        code, remaining, stderr = _finish(proc)
        assert code == 0
        assert remaining == b""
        _assert_stderr(stderr)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2.0)


def test_entrypoint_rejects_oversized_inbound_frame_and_keeps_serving() -> None:
    proc = _spawn(ENGINE_DIR)
    try:
        assert proc.stdin is not None
        proc.stdin.write(b'{"pad":"' + b"a" * (MAX_FRAME_BYTES + 10) + b'"}\n')
        proc.stdin.flush()
        reader = _PipeReader(proc.stdout)
        error = reader.read(3.0)
        assert error["kind"] == "error"
        assert error["error"] == {"code": "IPC_FRAME_TOO_LARGE", "retryable": False, "domain_code": None, "component": None}
        _send(proc, hello_frame(generation=5))
        assert reader.read(2.0)["result"] == {"state": "ready"}
        code, remaining, stderr = _finish(proc)
        assert code == 0
        assert remaining == b""
        _assert_stderr(stderr)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2.0)


def test_entrypoint_shutdown_replies_then_exits() -> None:
    proc = _spawn(ENGINE_DIR)
    try:
        _send(proc, hello_frame(generation=6))
        reader = _PipeReader(proc.stdout)
        reader.read()
        _send(proc, shutdown_frame(generation=6, deadline_ms=1000))
        assert reader.read(2.0)["result"] == {"accepted": True}
        started = time.monotonic()
        code = proc.wait(timeout=3.0)
        assert code == 0
        assert time.monotonic() - started < 3.0
        assert proc.stderr is not None
        _assert_stderr(proc.stderr.read())
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2.0)


def test_stream_isolation_failure_exits_without_serving(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    def _deny_dup(_fd: int) -> int:
        raise OSError("stdout duplicate denied")

    monkeypatch.setattr(os, "dup", _deny_dup)
    code = server_module.main(stdin=None, stdout=None)
    captured = capsys.readouterr()
    assert code == 1
    assert captured.out == ""
    assert _STDERR.fullmatch(captured.err.rstrip("\n")), captured.err
