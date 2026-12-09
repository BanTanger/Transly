"""DevTools transport: handshake, framing, request/response and one real capture."""

from __future__ import annotations

import base64
import io
import json
import socket
import struct
import threading

import pytest

from transly_engine.web import cdp


class FakeDevTools:
    """A loopback DevTools endpoint that answers one scripted method call."""

    def __init__(self, replies: dict[str, dict]) -> None:
        self.replies = replies
        self.methods: list[dict] = []
        self._server = socket.socket()
        self._server.bind(("127.0.0.1", 0))
        self._server.listen(1)
        self._server.settimeout(10)
        self.port = self._server.getsockname()[1]
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self._server.close()
        return False

    @property
    def url(self) -> str:
        return f"ws://127.0.0.1:{self.port}/devtools/browser/fake"

    @staticmethod
    def _mask(payload: bytes, key: bytes) -> bytes:
        repeated = (key * (len(payload) // 4 + 1))[: len(payload)]
        return bytes(a ^ b for a, b in zip(payload, repeated))

    @staticmethod
    def _recv(sock: socket.socket, count: int) -> bytes:
        data = b""
        while len(data) < count:
            chunk = sock.recv(count - len(data))
            if not chunk:
                raise ConnectionError("client closed")
            data += chunk
        return data

    def _read_frame(self, sock: socket.socket) -> dict:
        first, second = self._recv(sock, 2)
        length = second & 0x7F
        if length == 126:
            (length,) = struct.unpack("!H", self._recv(sock, 2))
        elif length == 127:
            (length,) = struct.unpack("!Q", self._recv(sock, 8))
        assert second & 0x80, "a client frame must be masked"
        key = self._recv(sock, 4)
        payload = self._mask(self._recv(sock, length), key)
        return json.loads(payload)

    @staticmethod
    def _send(sock: socket.socket, message: dict) -> None:
        payload = json.dumps(message).encode()
        header = bytearray([0x81])
        if len(payload) < 126:
            header.append(len(payload))
        elif len(payload) < 65536:
            header.append(126)
            header += struct.pack("!H", len(payload))
        else:
            header.append(127)
            header += struct.pack("!Q", len(payload))
        sock.sendall(bytes(header) + payload)

    def _serve(self) -> None:
        try:
            connection, _ = self._server.accept()
        except OSError:
            return
        with connection:
            request = b""
            while b"\r\n\r\n" not in request:
                request += connection.recv(4096)
            headers = {}
            for line in request.split(b"\r\n")[1:]:
                if b":" in line:
                    name, _, value = line.partition(b":")
                    headers[name.strip().lower()] = value.strip()
            challenge = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            accept = base64.b64encode(__import__("hashlib").sha1(challenge).digest())
            connection.sendall(
                b"HTTP/1.1 101 Switching Protocols\r\n"
                b"Upgrade: websocket\r\nConnection: Upgrade\r\n"
                b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n"
            )
            try:
                while True:
                    message = self._read_frame(connection)
                    self.methods.append(message)
                    self._send(connection, {"id": message["id"], "result": self.replies[message["method"]]})
            except (ConnectionError, OSError):
                return


def test_a_masked_request_gets_its_reply():
    with FakeDevTools({"Target.createTarget": {"targetId": "T1"}}) as server:
        connection = cdp.DevToolsConnection(server.url)
        try:
            session = cdp.DevToolsSession(connection)
            assert session.call("Target.createTarget", {"url": "about:blank"}) == {"targetId": "T1"}
        finally:
            connection.close()
    assert server.methods[0]["method"] == "Target.createTarget"


def test_payloads_beyond_the_small_frame_limit_round_trip():
    # A rendered article body easily exceeds 125 bytes: the extended length
    # encoding must decode, or every real page would fail.
    body = "x" * 70_000
    with FakeDevTools({"Runtime.evaluate": {"result": {"value": body}}}) as server:
        connection = cdp.DevToolsConnection(server.url)
        try:
            session = cdp.DevToolsSession(connection)
            assert session.evaluate("document.documentElement.outerHTML", session="S1") == body
        finally:
            connection.close()


def test_a_protocol_error_is_raised_not_swallowed():
    class Failing(FakeDevTools):
        def _serve(self) -> None:
            connection, _ = self._server.accept()
            with connection:
                request = b""
                while b"\r\n\r\n" not in request:
                    request += connection.recv(4096)
                connection.sendall(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                    b"Connection: Upgrade\r\n\r\n"
                )
                try:
                    message = self._read_frame(connection)
                    self._send(connection, {"id": message["id"], "error": {"message": "no such target"}})
                except (ConnectionError, OSError):
                    return

    with Failing({}) as server:
        connection = cdp.DevToolsConnection(server.url)
        try:
            with pytest.raises(cdp.DevToolsError, match="no such target"):
                cdp.DevToolsSession(connection).call("Target.createTarget")
        finally:
            connection.close()


def test_the_devtools_banner_is_read_from_stderr():
    # Chrome announces its endpoint on stderr; the reader must pick the URL out
    # of the surrounding warnings and keep draining the pipe afterwards.
    reader = cdp._BannerReader(
        io.StringIO("noise\nDevTools listening on ws://127.0.0.1:9/devtools/browser/x\nmore noise\n")
    )
    assert reader.endpoint(deadline=__import__("time").monotonic() + 5) == "ws://127.0.0.1:9/devtools/browser/x"


def test_a_browser_without_a_banner_fails():
    reader = cdp._BannerReader(io.StringIO(""))
    with pytest.raises(cdp.DevToolsError):
        reader.endpoint(deadline=__import__("time").monotonic() + 0.2)


def test_a_real_browser_captures_late_content():
    # A body that arrives after `load` is the SPA case the renderer exists for.
    # Skipped, not passed, when the machine has no supported browser.
    from transly_engine.web.render import locate_browser

    browser = locate_browser()
    if browser is None:
        pytest.skip("no supported system browser on this machine")
    profile = cdp.temporary_profile()
    try:
        html = cdp.capture(
            browser.executable,
            "data:text/html,<body><div id=r>shell</div>"
            "<script>setTimeout(()=>{document.getElementById('r').textContent='late content'},400)</script>",
            profile_dir=profile,
        )
    finally:
        __import__("shutil").rmtree(profile, ignore_errors=True)
    assert "late content" in html
