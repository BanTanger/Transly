"""Minimal Chrome DevTools Protocol driver for one-shot SPA capture.

The engine renders JavaScript pages with the *system* Chromium browser and
never ships one. Driving it through the DevTools Protocol directly keeps the
package free of a bundled driver: Playwright's Python client alone adds a
~150 MB Node driver to the sidecar even when it reuses the system browser.

The protocol surface used here is deliberately tiny: launch the browser with a
throwaway profile, attach to one page target, wait for the document and its
late content, read ``document.documentElement.outerHTML``, close the target and
kill the browser. Nothing else is exposed.

Wire format: one JSON message per WebSocket text frame, the same shape the
DevTools frontend speaks (``{"id": n, "method": ..., "params": ...}``).
"""

from __future__ import annotations

import base64
import json
import os
import struct
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

__all__ = ["DevToolsError", "capture"]

# A page that never finishes loading must not hang a Job. The numbers are the
# observed behaviour of real article pages: a static page settles in ~0.3 s, an
# SPA that fetches its body after ``load`` in 1-3 s.
SETTLE_FLOOR = 1.5
SETTLE_QUIET = 0.6
CAPTURE_TIMEOUT = 30.0
_DEVTOOLS_PREFIX = "DevTools listening on "


class DevToolsError(RuntimeError):
    """The browser could not be launched or the protocol exchange failed."""


@dataclass(frozen=True, slots=True)
class _Frame:
    final: bool
    opcode: int
    payload: bytes


def _mask(payload: bytes, key: bytes) -> bytes:
    if not payload:
        return payload
    repeated = (key * (len(payload) // 4 + 1))[: len(payload)]
    return bytes(a ^ b for a, b in zip(payload, repeated))


def _encode_text(payload: bytes) -> bytes:
    """One masked client frame: browsers close a connection that is not masked."""

    header = bytearray([0x81])  # FIN + text opcode
    length = len(payload)
    if length < 126:
        header.append(0x80 | length)
    elif length < 65536:
        header.append(0x80 | 126)
        header += struct.pack("!H", length)
    else:
        header.append(0x80 | 127)
        header += struct.pack("!Q", length)
    key = os.urandom(4)
    header += key
    return bytes(header) + _mask(payload, key)


class DevToolsConnection:
    """A WebSocket to the browser's DevTools endpoint, one JSON message at a time."""

    def __init__(self, url: str, *, timeout: float = CAPTURE_TIMEOUT) -> None:
        import socket

        if not url.startswith("ws://"):
            raise DevToolsError(f"unsupported DevTools endpoint {url!r}")
        host_port, _, path = url[len("ws://") :].partition("/")
        host, _, port = host_port.partition(":")
        self._socket = socket.create_connection((host, int(port)), timeout=timeout)
        self._buffer = b""
        request = (
            f"GET /{path} HTTP/1.1\r\n"
            f"Host: {host_port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._socket.sendall(request.encode("ascii"))
        header, _, self._buffer = self._read_until(b"\r\n\r\n").partition(b"\r\n\r\n")
        status = header.split(b"\r\n", 1)[0]
        if b" 101 " not in status:
            raise DevToolsError(f"DevTools handshake failed: {status.decode('latin-1', 'replace')}")

    def _read_until(self, marker: bytes) -> bytes:
        while marker not in self._buffer:
            chunk = self._socket.recv(65536)
            if not chunk:
                raise DevToolsError("DevTools connection closed during handshake")
            self._buffer += chunk
        return self._buffer

    def _read_exactly(self, count: int) -> bytes:
        while len(self._buffer) < count:
            chunk = self._socket.recv(65536)
            if not chunk:
                raise DevToolsError("DevTools connection closed")
            self._buffer += chunk
        head, self._buffer = self._buffer[:count], self._buffer[count:]
        return head

    def _read_frame(self) -> _Frame:
        first, second = self._read_exactly(2)
        length = second & 0x7F
        if length == 126:
            (length,) = struct.unpack("!H", self._read_exactly(2))
        elif length == 127:
            (length,) = struct.unpack("!Q", self._read_exactly(8))
        key = self._read_exactly(4) if second & 0x80 else b""
        payload = self._read_exactly(length)
        return _Frame(
            final=bool(first & 0x80),
            opcode=first & 0x0F,
            payload=_mask(payload, key) if key else payload,
        )

    def send(self, message: dict[str, Any]) -> None:
        self._socket.sendall(_encode_text(json.dumps(message).encode("utf-8")))

    def receive(self) -> dict[str, Any]:
        """The next JSON message, transparently skipping pings and reassembling fragments."""

        payload = b""
        while True:
            frame = self._read_frame()
            if frame.opcode == 0x8:
                raise DevToolsError("DevTools closed the connection")
            if frame.opcode == 0x9:  # ping: the protocol requires a masked pong
                self._socket.sendall(b"\x8a\x80" + os.urandom(4))
                continue
            if frame.opcode == 0xA:
                continue
            payload += frame.payload
            if frame.final:
                return json.loads(payload.decode("utf-8"))

    def close(self) -> None:
        try:
            self._socket.close()
        except OSError:
            pass


class DevToolsSession:
    """Idiomatic request/response over :class:`DevToolsConnection`."""

    def __init__(self, connection: DevToolsConnection) -> None:
        self._connection = connection
        self._next_id = 0

    def call(self, method: str, params: dict[str, Any] | None = None, *, session: str | None = None) -> dict[str, Any]:
        self._next_id += 1
        message: dict[str, Any] = {"id": self._next_id, "method": method, "params": params or {}}
        if session is not None:
            message["sessionId"] = session
        self._connection.send(message)
        while True:
            reply = self._connection.receive()
            if reply.get("id") == self._next_id:
                if "error" in reply:
                    raise DevToolsError(f"{method} failed: {reply['error']}")
                return reply.get("result", {})
            # Anything else is an event for a domain this driver never enables;
            # it is dropped rather than buffered into memory nobody reads.

    def evaluate(self, expression: str, *, session: str) -> Any:
        result = self.call(
            "Runtime.evaluate",
            {"expression": expression, "returnByValue": True, "awaitPromise": True},
            session=session,
        )
        if result.get("exceptionDetails"):
            raise DevToolsError(f"page evaluation failed: {result['exceptionDetails'].get('text')}")
        return result.get("result", {}).get("value")


class _BannerReader:
    """Reads the browser's stderr on a thread until the banner, then keeps draining.

    Both halves matter. The banner is read before any protocol call, and the
    pipe is drained afterwards: Chrome writes more than a pipe buffer of
    warnings while rendering, and a full pipe blocks the browser mid-render.
    """

    def __init__(self, stderr: Any) -> None:
        import threading

        self._thread = threading.Thread(target=self._pump, args=(stderr,), daemon=True)
        self._found: str | None = None
        self._thread.start()

    def _pump(self, stderr: Any) -> None:
        try:
            for line in stderr:
                if self._found is None and _DEVTOOLS_PREFIX in line:
                    self._found = line.split(_DEVTOOLS_PREFIX, 1)[1].strip()
                # After the banner the lines are discarded: the thread exists to
                # keep the pipe empty, not to collect a log nobody reads.
        except (OSError, ValueError):
            return

    def endpoint(self, *, deadline: float) -> str:
        while time.monotonic() < deadline:
            if self._found is not None:
                return self._found
            if not self._thread.is_alive():
                break
            time.sleep(0.02)
        if self._found is not None:
            return self._found
        raise DevToolsError("the browser never announced a DevTools endpoint")


# After `load`, SPA content keeps arriving. Poll the text and stop once it has
# been quiet for SETTLE_QUIET, with SETTLE_FLOOR as the minimum so a page whose
# body lands right after load is not read as the shell. ``textContent`` is used
# instead of ``innerText`` because it needs no layout and this runs every 200 ms.
_PROGRESS_EXPRESSION = "(document.body ? document.body.textContent.length : 0)"


def _settle(session: DevToolsSession, target: str, *, deadline: float) -> None:
    started = time.monotonic()
    last = None
    quiet_since = None
    while True:
        now = time.monotonic()
        if now >= deadline:
            return
        length = session.evaluate(_PROGRESS_EXPRESSION, session=target)
        if length != last:
            last = length
            quiet_since = now
        elif quiet_since is not None and now - quiet_since >= SETTLE_QUIET and now - started >= SETTLE_FLOOR:
            return
        time.sleep(0.2)


def capture(
    executable: str | Path,
    url: str,
    *,
    profile_dir: str | Path,
    timeout: float = CAPTURE_TIMEOUT,
) -> str:
    """Render ``url`` once in a throwaway profile and return the final DOM.

    ``profile_dir`` must be a fresh directory: the browser never touches the
    user's profile, storage state or cookie jar. The browser is killed before
    this function returns, including on failure.
    """

    import subprocess

    args = [
        str(executable),
        "--headless=new",
        "--disable-gpu",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-sync",
        f"--user-data-dir={profile_dir}",
        "--remote-debugging-port=0",
        "about:blank",
    ]
    # A new session puts the browser's helper processes in their own group, so
    # one kill takes the whole tree and a crashed render leaves nothing behind.
    process = subprocess.Popen(
        args,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        start_new_session=os.name != "nt",
    )
    deadline = time.monotonic() + timeout
    connection: DevToolsConnection | None = None
    reader = _BannerReader(process.stderr)
    try:
        endpoint = reader.endpoint(deadline=min(deadline, time.monotonic() + 15.0))
        connection = DevToolsConnection(endpoint, timeout=max(1.0, deadline - time.monotonic()))
        session = DevToolsSession(connection)
        target = session.call("Target.createTarget", {"url": "about:blank"})["targetId"]
        attached = session.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
        session.call("Page.enable", session=attached)
        navigation = session.call("Page.navigate", {"url": url}, session=attached)
        if navigation.get("errorText"):
            raise DevToolsError(f"navigation failed: {navigation['errorText']}")
        _settle(session, attached, deadline=deadline)
        html = session.evaluate("document.documentElement.outerHTML", session=attached)
        if not isinstance(html, str) or not html:
            raise DevToolsError("the rendered document was empty")
        return html
    except OSError as error:
        raise DevToolsError(f"the browser could not be launched: {error}") from error
    finally:
        if connection is not None:
            connection.close()
        _terminate(process)


def _terminate(process: Any) -> None:
    import subprocess

    if process.poll() is not None:
        return
    try:
        if os.name != "nt":
            os.killpg(process.pid, 9)
        else:
            process.kill()
    except (ProcessLookupError, PermissionError):
        process.kill()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)


def temporary_profile() -> Path:
    """A fresh profile directory the caller removes after :func:`capture`."""

    import tempfile

    return Path(tempfile.mkdtemp(prefix="transly-render-"))
