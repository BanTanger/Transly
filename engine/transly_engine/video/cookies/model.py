"""Shared value types for the cookie reading adapters."""

from __future__ import annotations

from dataclasses import dataclass
from enum import Enum


class Browser(str, Enum):
    """The fixed session-source enum from docs/design/18-video-link.md §契约."""

    NONE = "none"
    FIREFOX = "firefox"
    CHROME = "chrome"
    EDGE = "edge"
    SAFARI = "safari"


class Platform(str, Enum):
    """The two supported desktop platforms."""

    MACOS = "macos"
    WINDOWS = "windows"


@dataclass(frozen=True, slots=True)
class CookieRecord:
    """One decrypted, normalised cookie value.

    ``expires`` is a POSIX timestamp in seconds; ``None`` marks a session cookie
    (expiry 0 in the source). The record never carries the encrypted blob or any
    file path.
    """

    name: str
    value: str
    domain: str
    path: str
    secure: bool
    expires: int | None


__all__ = ["Browser", "CookieRecord", "Platform"]
