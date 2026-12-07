"""Eight-cell browser support matrix, asserted cell by cell."""

from __future__ import annotations

from transly_engine.video.cookies import (
    Browser,
    CellStatus,
    Platform,
    can_initiate_read,
    capability,
    preselect,
    requires_authorization,
)

MACOS = Platform.MACOS
WINDOWS = Platform.WINDOWS


def test_macos_firefox_available() -> None:
    cell = capability(MACOS, Browser.FIREFOX)
    assert cell.status is CellStatus.AVAILABLE
    assert not requires_authorization(MACOS, Browser.FIREFOX)


def test_macos_chrome_requires_keychain() -> None:
    cell = capability(MACOS, Browser.CHROME)
    assert cell.status is CellStatus.REQUIRED
    assert requires_authorization(MACOS, Browser.CHROME)
    assert "Keychain" in cell.gate


def test_macos_edge_requires_keychain() -> None:
    cell = capability(MACOS, Browser.EDGE)
    assert cell.status is CellStatus.REQUIRED
    assert "Keychain" in cell.gate


def test_macos_safari_requires_full_disk_access() -> None:
    cell = capability(MACOS, Browser.SAFARI)
    assert cell.status is CellStatus.REQUIRED
    assert "Full Disk Access" in cell.gate


def test_windows_firefox_available() -> None:
    cell = capability(WINDOWS, Browser.FIREFOX)
    assert cell.status is CellStatus.AVAILABLE
    assert not requires_authorization(WINDOWS, Browser.FIREFOX)


def test_windows_chrome_direct_read_disabled() -> None:
    cell = capability(WINDOWS, Browser.CHROME)
    assert cell.status is CellStatus.UNSUPPORTED
    assert not can_initiate_read(WINDOWS, Browser.CHROME)
    assert "App-Bound" in cell.gate


def test_windows_edge_direct_read_disabled() -> None:
    cell = capability(WINDOWS, Browser.EDGE)
    assert cell.status is CellStatus.UNSUPPORTED
    assert not can_initiate_read(WINDOWS, Browser.EDGE)


def test_windows_safari_unsupported() -> None:
    cell = capability(WINDOWS, Browser.SAFARI)
    assert cell.status is CellStatus.UNSUPPORTED
    assert not can_initiate_read(WINDOWS, Browser.SAFARI)


def test_anonymous_is_never_a_cookie_read() -> None:
    assert not can_initiate_read(MACOS, Browser.NONE)
    assert not can_initiate_read(WINDOWS, Browser.NONE)


def test_anonymous_requires_no_authorization() -> None:
    assert not requires_authorization(MACOS, Browser.NONE)
    assert not requires_authorization(WINDOWS, Browser.NONE)


def test_preselect_firefox_when_installed() -> None:
    assert preselect(MACOS, frozenset({Browser.FIREFOX, Browser.CHROME})) is Browser.FIREFOX
    assert preselect(WINDOWS, frozenset({Browser.FIREFOX})) is Browser.FIREFOX


def test_preselect_nothing_when_firefox_missing() -> None:
    # Never falls back to the system default browser.
    assert preselect(MACOS, frozenset({Browser.CHROME, Browser.EDGE})) is None
    assert preselect(WINDOWS, frozenset()) is None


def test_every_cell_is_reachable() -> None:
    platforms = (MACOS, WINDOWS)
    browsers = (Browser.FIREFOX, Browser.CHROME, Browser.EDGE, Browser.SAFARI)
    seen = {(platform, browser) for platform in platforms for browser in browsers}
    assert len(seen) == 8
    for platform, browser in seen:
        assert capability(platform, browser).status is not None
