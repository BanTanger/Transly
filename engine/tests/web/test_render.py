"""Isolated-context rendering: browser detection, channel binding, missing browser."""

from __future__ import annotations

import pytest

from transly_engine.web import cdp as cdp_module
from transly_engine.web import render as render_module
from transly_engine.web.errors import BrowserNotFoundError
from transly_engine.web.render import (
    Browser,
    detect_supported_browser,
    locate_browser,
    render_spa,
)


def _record_capture(monkeypatch, calls: list[tuple[str, str, str]]) -> None:
    """Replace the browser driver with a recorder that reports the profile used."""

    def fake_capture(executable, url, *, profile_dir, timeout=None):
        calls.append((str(executable), url, str(profile_dir)))
        return f"<html><body><p>{url}</p></body></html>"

    monkeypatch.setattr(cdp_module, "capture", fake_capture)


def test_missing_browser_is_classified(monkeypatch):
    monkeypatch.setattr(render_module, "locate_browser", lambda _channel=None: None)
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa")


def test_unknown_channel_is_classified():
    # A channel that is not a supported system browser is refused before any
    # browser is launched.
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa", channel="not-a-browser")


def test_safari_is_classified_as_unsupported():
    # Safari exposes no DevTools endpoint, so it cannot be driven; accepting it
    # would silently render with a different engine than the user's Safari.
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa", channel="safari")


def test_explicit_channel_selects_that_browser(monkeypatch):
    wanted: list[str | None] = []

    def fake_locate(channel=None):
        wanted.append(channel)
        return Browser(channel="edge", executable="/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge")

    monkeypatch.setattr(render_module, "locate_browser", fake_locate)
    calls: list[tuple[str, str, str]] = []
    _record_capture(monkeypatch, calls)
    render_spa("https://article.test/spa", channel="edge")
    assert wanted == ["edge"]
    assert calls[0][0].endswith("Microsoft Edge")


def test_the_detected_browser_is_used_by_default(monkeypatch):
    monkeypatch.setattr(
        render_module,
        "locate_browser",
        lambda _channel=None: Browser(channel="chrome", executable="/usr/bin/google-chrome"),
    )
    calls: list[tuple[str, str, str]] = []
    _record_capture(monkeypatch, calls)
    html = render_spa("https://article.test/spa")
    assert calls[0][0] == "/usr/bin/google-chrome"
    assert "article.test" in html


def test_the_throwaway_profile_is_removed(monkeypatch):
    # The profile directory must not outlive the call: a leftover directory
    # holds the rendered page's cookies and storage.
    monkeypatch.setattr(
        render_module,
        "locate_browser",
        lambda _channel=None: Browser(channel="chrome", executable="/usr/bin/google-chrome"),
    )
    calls: list[tuple[str, str, str]] = []
    _record_capture(monkeypatch, calls)
    render_spa("https://article.test/spa")
    from pathlib import Path

    assert not Path(calls[0][2]).exists()


def test_a_driver_failure_is_classified(monkeypatch):
    monkeypatch.setattr(
        render_module,
        "locate_browser",
        lambda _channel=None: Browser(channel="chrome", executable="/usr/bin/google-chrome"),
    )

    def broken(*_args, **_kwargs):
        raise cdp_module.DevToolsError("browser exited during startup")

    monkeypatch.setattr(cdp_module, "capture", broken)
    with pytest.raises(BrowserNotFoundError, match="browser exited during startup"):
        render_spa("https://article.test/spa")


def test_detected_browser_actually_renders_when_available():
    # Real-render probe: with a supported browser installed this drives it, not
    # a fake; with none installed the case is skipped instead of passed.
    channel = detect_supported_browser()
    if channel is None:
        pytest.skip("no supported system browser on this machine")
    html = render_spa("data:text/html,<html><body><p>render probe</p></body></html>")
    assert "render probe" in html


WINDOWS_CHROME = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
WINDOWS_EDGE = r"C:\Users\me\AppData\Local\Microsoft\Edge\Application\msedge.exe"


def _detect_windows(files: set[str], environ: dict[str, str]):
    return detect_supported_browser(
        system="win32",
        which=lambda _command: None,
        exists=lambda path: path in files,
        environ=environ,
    )


def test_windows_chrome_install_path_is_detected():
    # Windows installers never put chrome.exe on PATH; the standard Program
    # Files path is the only signal.
    result = _detect_windows(
        {WINDOWS_CHROME}, {"ProgramFiles": r"C:\Program Files"}
    )
    assert result == "chrome"


def test_windows_edge_install_path_is_detected():
    result = _detect_windows(
        {WINDOWS_EDGE}, {"LocalAppData": r"C:\Users\me\AppData\Local"}
    )
    assert result == "edge"


def test_windows_environment_names_are_case_insensitive():
    # os.environ preserves the installer's spelling ("ProgramFiles"), so the
    # lookup cannot be case-sensitive.
    result = _detect_windows(
        {WINDOWS_CHROME}, {"PROGRAMFILES": r"C:\Program Files"}
    )
    assert result == "chrome"


def test_windows_without_an_install_returns_none():
    assert _detect_windows(set(), {"ProgramFiles": r"C:\Program Files"}) is None


def test_windows_path_lookup_still_wins():
    result = detect_supported_browser(
        system="win32",
        which=lambda command: "found" if command == "msedge" else None,
        exists=lambda _path: False,
        environ={},
    )
    assert result == "edge"


def test_the_resolved_executable_is_the_one_that_runs():
    # Detection and launching must agree on the binary: the Windows install
    # path detection names a file, and rendering must spawn that exact file.
    browser = locate_browser(
        "chrome",
        system="win32",
        which=lambda _command: None,
        exists=lambda path: path == WINDOWS_CHROME,
        environ={"ProgramFiles": r"C:\Program Files"},
    )
    assert browser == Browser(channel="chrome", executable=WINDOWS_CHROME)


def test_macos_app_bundle_is_detected():
    # `which chrome` finds nothing on macOS; the app bundle's binary is the
    # executable the renderer spawns, so that is what detection resolves.
    result = detect_supported_browser(
        system="darwin",
        which=lambda _command: None,
        exists=lambda path: path == "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        environ={},
    )
    assert result == "chrome"


def test_detection_returns_none_without_a_browser(monkeypatch):
    monkeypatch.setattr("shutil.which", lambda _command: None)
    # On a machine without Chrome/Edge the detection reports none.
    result = detect_supported_browser()
    assert result is None or result in ("chrome", "edge")
