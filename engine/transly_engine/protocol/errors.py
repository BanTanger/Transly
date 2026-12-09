"""Classified transport faults and restricted stderr diagnostics.

The outer envelope vocabulary is frozen in ``crates/core/src/ipc.rs``. This
module only names it; it never invents a seventh method or a new transport code.
"""

from __future__ import annotations

import re
import sys
import threading
from enum import Enum
from typing import TextIO


class TransportCode(str, Enum):
    """Frozen ``TransportCode`` enum from ``docs/design/20-desktop-integration.md`` §2."""

    PERMISSION_DENIED = "PERMISSION_DENIED"
    PERMISSION_RESTART_REQUIRED = "PERMISSION_RESTART_REQUIRED"
    HOTKEY_CONFLICT = "HOTKEY_CONFLICT"
    CAPTURE_CANCELLED = "CAPTURE_CANCELLED"
    SELECTION_UNAVAILABLE = "SELECTION_UNAVAILABLE"
    CLIPBOARD_CHANGED = "CLIPBOARD_CHANGED"
    PROTECTED_CONTENT = "PROTECTED_CONTENT"
    AUDIO_DEVICE_LOST = "AUDIO_DEVICE_LOST"
    AUDIO_OVERRUN = "AUDIO_OVERRUN"
    ENGINE_NOT_READY = "ENGINE_NOT_READY"
    ENGINE_CRASHED = "ENGINE_CRASHED"
    IPC_EOF = "IPC_EOF"
    PROTOCOL_MISMATCH = "PROTOCOL_MISMATCH"
    IPC_FRAME_TOO_LARGE = "IPC_FRAME_TOO_LARGE"
    EVENT_GAP = "EVENT_GAP"
    CURSOR_STALE = "CURSOR_STALE"
    PACKAGE_INCOMPATIBLE = "PACKAGE_INCOMPATIBLE"
    DATABASE_TOO_NEW = "DATABASE_TOO_NEW"


class ProtocolFault(Exception):
    """A frame violated the transport contract.

    ``code`` is a frozen :class:`TransportCode`; ``fatal`` means the engine stops
    accepting requests after the error frame is written. ``request_id`` and
    ``engine_generation`` are the values to echo, already sanitised by the frame
    layer.
    """

    def __init__(
        self,
        code: TransportCode,
        *,
        retryable: bool = False,
        fatal: bool = False,
        request_id: str | None = None,
        engine_generation: int | None = None,
    ) -> None:
        super().__init__(code.value)
        self.code = code
        self.retryable = retryable
        self.fatal = fatal
        self.request_id = request_id
        self.engine_generation = engine_generation


class CapabilityUnavailable(RuntimeError):
    """No delivered pipeline capability can serve the requested stage.

    Raised by a dispatcher; the worker turns it into ``ENGINE_NOT_READY`` with
    ``retryable=true``. ``component`` names the missing dependency (a Python
    module, an external binary, or a model id) when the fault is a deterministic
    install problem, so the UI can name what is absent; ``None`` is a bare
    not-ready. It must never be replaced by a fabricated unit result.
    """

    def __init__(self, reason: str, *, component: str | None = None) -> None:
        super().__init__(reason)
        self.reason = reason
        self.component = component


class CapabilityFailure(RuntimeError):
    """A delivered capability failed with a frozen domain code.

    ``domain_code`` is a closed domain code (``VL_*`` for video links, ``WEB_*``
    for web links) carried across the engine boundary so the Rust worker can
    populate ``Job.error``. ``retryable`` mirrors the transport retry flag:
    network, timeout and rate-limit are transient; every other class is
    deterministic. ``detail`` names a rule, never a URL, path, cookie or secret.
    """

    def __init__(
        self,
        domain_code: str,
        *,
        detail: str = "",
        retryable: bool = False,
    ) -> None:
        super().__init__(domain_code)
        self.domain_code = domain_code
        self.detail = detail
        self.retryable = retryable


class JobCancelled(RuntimeError):
    """A dispatcher observed its cancel token and stopped before producing output."""


class DispatchContractError(RuntimeError):
    """A dispatcher returned output that violates the frozen unit contract."""


_LEVELS = frozenset({"info", "warn", "error"})
_CLASS = re.compile(r"[a-z_]{1,32}\Z")
_PREFIX = "transly-engine"


class Diagnostics:
    """Write only ``transly-engine <level> <class>`` lines to stderr.

    No JSON, IDs, paths, URLs, exception messages or tracebacks. The supervisor
    classifies the class token and counts anything else as unclassified.
    """

    def __init__(self, stream: TextIO | None = None) -> None:
        self._stream = stream if stream is not None else sys.stderr
        self._lock = threading.Lock()

    def emit(self, level: str, code: str) -> None:
        if level not in _LEVELS:
            raise ValueError(f"invalid diagnostic level {level!r}")
        if _CLASS.fullmatch(code) is None:
            raise ValueError(f"invalid diagnostic class {code!r}")
        line = f"{_PREFIX} {level} {code}\n"
        with self._lock:
            try:
                self._stream.write(line)
                self._stream.flush()
            except (OSError, ValueError):
                # A closed stderr must not take the control loop down.
                pass
