"""Frozen video-link error vocabulary.

``VideoLinkError`` mirrors ``crates/core/src/enums.rs`` and is closed: a video
worker may only report one of these codes and must never invent a new one. Raw
exceptions stay inside the worker and are classified here before any event
crosses the IPC boundary.
"""

from __future__ import annotations

from enum import Enum


class VideoLinkError(str, Enum):
    """The closed ``VL_*`` domain-code set for the video link pipeline."""

    LOGIN_REQUIRED = "VL_LOGIN_REQUIRED"
    REGION_RESTRICTED = "VL_REGION_RESTRICTED"
    COOKIE_ABE = "VL_COOKIE_ABE"
    SAFARI_PERMISSION = "VL_SAFARI_PERMISSION"
    KEYCHAIN_DENIED = "VL_KEYCHAIN_DENIED"
    YTDLP_OUTDATED = "VL_YTDLP_OUTDATED"
    DISK_FULL = "VL_DISK_FULL"
    COOKIE_SNAPSHOT_BUSY = "VL_COOKIE_SNAPSHOT_BUSY"
    COOKIE_DATABASE_TOO_LARGE = "VL_COOKIE_DATABASE_TOO_LARGE"
    COOKIE_FILE_INVALID = "VL_COOKIE_FILE_INVALID"
    COOKIE_FILE_NO_MATCH = "VL_COOKIE_FILE_NO_MATCH"
    BROWSER_NOT_FOUND = "VL_BROWSER_NOT_FOUND"
    BROWSER_UNSUPPORTED = "VL_BROWSER_UNSUPPORTED"
    NOT_SINGLE_MEDIA = "VL_NOT_SINGLE_MEDIA"
    NO_AUDIO_FORMAT = "VL_NO_AUDIO_FORMAT"
    NO_AUDIO_TRACK = "VL_NO_AUDIO_TRACK"
    HARDSUB_REGION_INVALID = "VL_HARDSUB_REGION_INVALID"
    MEDIA_TOO_LARGE = "VL_MEDIA_TOO_LARGE"
    RATE_LIMITED = "VL_RATE_LIMITED"
    TIMEOUT = "VL_TIMEOUT"
    NETWORK = "VL_NETWORK"
    ASR_FAILED = "VL_ASR_FAILED"
    CLEANUP_FAILED = "VL_CLEANUP_FAILED"
    EXTRACTION_FAILED = "VL_EXTRACTION_FAILED"


class CookieError(Exception):
    """A cookie read/import failure that maps to one ``VideoLinkError`` code.

    ``detail`` is safe to log or return: it names a rule or a line number and
    never contains a cookie value, URL, path, HTTP header or decrypted secret.
    ``line`` is set only for cookies.txt format failures and is 1-based.
    """

    def __init__(
        self,
        code: VideoLinkError,
        *,
        line: int | None = None,
        detail: str = "",
    ) -> None:
        super().__init__(code.value)
        self.code = code
        self.line = line
        self.detail = detail

    def __str__(self) -> str:  # pragma: no cover - diagnostics only
        if self.line is not None:
            return f"{self.code.value} at line {self.line}: {self.detail}"
        if self.detail:
            return f"{self.code.value}: {self.detail}"
        return self.code.value


class AuthorizationError(Exception):
    """A single-Job file-grant invariant was violated.

    This is a security boundary, not a user-actionable ``VL_*`` failure, so it
    deliberately has no domain code. ``kind`` is one of ``grant_unknown``,
    ``grant_mismatch``, ``grant_reused`` or ``grant_revoked``.
    """

    def __init__(self, kind: str, *, detail: str = "") -> None:
        super().__init__(kind)
        self.kind = kind
        self.detail = detail


__all__ = ["AuthorizationError", "CookieError", "VideoLinkError"]
