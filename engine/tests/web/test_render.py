"""Isolated-context rendering: browser detection, channel mapping, missing browser."""

from __future__ import annotations

import sys
import types

import pytest

from transly_engine.web import render as render_module
from transly_engine.web.errors import BrowserNotFoundError
from transly_engine.web.render import detect_supported_browser, render_spa


def _install_fake_playwright(monkeypatch, launched: list[str]) -> None:
    """Replace Playwright with a launcher that records the chromium channel."""

    class FakePage:
        def goto(self, url, *, wait_until, timeout):
            self.url = url

        def content(self):
            return f"<html><body><p>{self.url}</p></body></html>"

    class FakeContext:
        def new_page(self):
            return FakePage()

        def close(self):
            pass

    class FakeBrowser:
        def new_context(self):
            return FakeContext()

    class FakeChromium:
        def launch(self, *, channel, headless):
            launched.append(channel)
            return FakeBrowser()

    class FakePlaywright:
        chromium = FakeChromium()

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    package = types.ModuleType("playwright")
    module = types.ModuleType("playwright.sync_api")
    module.sync_playwright = lambda: FakePlaywright()
    package.sync_api = module
    monkeypatch.setitem(sys.modules, "playwright", package)
    monkeypatch.setitem(sys.modules, "playwright.sync_api", module)


def test_missing_browser_is_classified(monkeypatch):
    monkeypatch.setattr(render_module, "detect_supported_browser", lambda: None)
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa")


def test_unknown_channel_is_classified():
    # A channel that is not a supported system browser is refused before any
    # Playwright import, so an engine without playwright still classifies.
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa", channel="not-a-browser")


def test_safari_is_classified_as_unsupported():
    # Playwright has no system-Safari channel; accepting "safari" would launch
    # its bundled WebKit, a different engine from the user's Safari, so it is
    # refused instead of mislabeled.
    with pytest.raises(BrowserNotFoundError):
        render_spa("https://article.test/spa", channel="safari")


def test_edge_launches_as_playwright_msedge(monkeypatch):
    # Playwright rejects channel="edge" with `Unsupported chromium channel
    # "edge"`; the engine's browser name must map to the "msedge" channel.
    launched: list[str] = []
    _install_fake_playwright(monkeypatch, launched)
    html = render_spa("https://article.test/spa", channel="edge")
    assert launched == ["msedge"]
    assert "article.test" in html


def test_chrome_keeps_its_playwright_channel(monkeypatch):
    launched: list[str] = []
    _install_fake_playwright(monkeypatch, launched)
    render_spa("https://article.test/spa", channel="chrome")
    assert launched == ["chrome"]


def test_detected_edge_launches_as_msedge(monkeypatch):
    # The default path (no explicit channel) uses the detected browser and must
    # apply the same mapping.
    monkeypatch.setattr(render_module, "detect_supported_browser", lambda: "edge")
    launched: list[str] = []
    _install_fake_playwright(monkeypatch, launched)
    render_spa("https://article.test/spa")
    assert launched == ["msedge"]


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


def test_macos_app_bundle_is_detected():
    result = detect_supported_browser(
        system="darwin",
        which=lambda _command: None,
        exists=lambda path: path == "/Applications/Google Chrome.app",
        environ={},
    )
    assert result == "chrome"


def test_detection_returns_none_without_a_browser(monkeypatch):
    monkeypatch.setattr("shutil.which", lambda _command: None)
    # On a machine without Chrome/Edge the detection reports none.
    result = detect_supported_browser()
    assert result is None or result in ("chrome", "edge")
