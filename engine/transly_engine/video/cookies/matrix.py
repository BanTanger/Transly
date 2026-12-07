"""Table-driven browser support matrix (docs/design/18-video-link.md §浏览器支持矩阵).

The eight cells are data, not scattered conditionals: each (platform, browser)
pair maps to a status and the gate that gates it. Consumers ask "can I initiate
a direct read" and "does it need OS authorization" against this table, so the
matrix is asserted cell by cell in tests rather than re-derived at each call.
"""

from __future__ import annotations

from dataclasses import dataclass
from enum import Enum

from .model import Browser, Platform


class CellStatus(str, Enum):
    AVAILABLE = "available"  # readable without authorization
    REQUIRED = "required"  # readable only after an OS authorization
    UNSUPPORTED = "unsupported"  # product disables the direct read


@dataclass(frozen=True, slots=True)
class Cell:
    platform: Platform
    browser: Browser
    status: CellStatus
    gate: str  # the OS gate or the reason the path is disabled


_MATRIX: dict[tuple[Platform, Browser], Cell] = {
    (Platform.MACOS, Browser.FIREFOX): Cell(
        Platform.MACOS, Browser.FIREFOX, CellStatus.AVAILABLE,
        "plaintext cookies.sqlite, no authorization",
    ),
    (Platform.MACOS, Browser.CHROME): Cell(
        Platform.MACOS, Browser.CHROME, CellStatus.REQUIRED,
        "macOS Keychain: Chrome Safe Storage",
    ),
    (Platform.MACOS, Browser.EDGE): Cell(
        Platform.MACOS, Browser.EDGE, CellStatus.REQUIRED,
        "macOS Keychain: Microsoft Edge Safe Storage",
    ),
    (Platform.MACOS, Browser.SAFARI): Cell(
        Platform.MACOS, Browser.SAFARI, CellStatus.REQUIRED,
        "Full Disk Access for Cookies.binarycookies",
    ),
    (Platform.WINDOWS, Browser.FIREFOX): Cell(
        Platform.WINDOWS, Browser.FIREFOX, CellStatus.AVAILABLE,
        "plaintext cookies.sqlite, no authorization",
    ),
    (Platform.WINDOWS, Browser.CHROME): Cell(
        Platform.WINDOWS, Browser.CHROME, CellStatus.UNSUPPORTED,
        "Chrome 127+ App-Bound Encryption blocks third-party decryption",
    ),
    (Platform.WINDOWS, Browser.EDGE): Cell(
        Platform.WINDOWS, Browser.EDGE, CellStatus.UNSUPPORTED,
        "Chromium App-Bound Encryption risk; direct read disabled",
    ),
    (Platform.WINDOWS, Browser.SAFARI): Cell(
        Platform.WINDOWS, Browser.SAFARI, CellStatus.UNSUPPORTED,
        "no supported Windows Safari",
    ),
}

# The product preselects Firefox only when it is installed (any platform).
_PRESELECT_BROWSER = Browser.FIREFOX


def capability(platform: Platform, browser: Browser) -> Cell:
    """Return the matrix cell for a (platform, browser) pair.

    ``browser`` ``none`` is anonymous parsing, which is always allowed and never
    touches a cookie database; it is not a matrix cell.
    """
    return _MATRIX[(platform, browser)]


def can_initiate_read(platform: Platform, browser: Browser) -> bool:
    """Whether a direct cookie read may be initiated at all."""
    if browser is Browser.NONE:
        return False  # anonymous: allowed, but there is nothing to read
    return capability(platform, browser).status is not CellStatus.UNSUPPORTED


def requires_authorization(platform: Platform, browser: Browser) -> bool:
    """Whether the cell needs an OS authorization before it may be read.

    Anonymous parsing (``Browser.NONE``) reads no cookie database, so it never
    needs authorization.
    """
    if browser is Browser.NONE:
        return False
    return capability(platform, browser).status is CellStatus.REQUIRED


def preselect(platform: Platform, installed: frozenset[Browser]) -> Browser | None:
    """The browser the UI preselects, or ``None`` when Firefox is not installed.

    It never falls back to the system default browser; an anonymous start is
    represented by ``Browser.NONE`` and is always available.
    """
    if _PRESELECT_BROWSER in installed:
        return _PRESELECT_BROWSER
    return None


__all__ = [
    "Browser",
    "Cell",
    "CellStatus",
    "Platform",
    "can_initiate_read",
    "capability",
    "preselect",
    "requires_authorization",
]
