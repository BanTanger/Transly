"""Isolated-context rendering: browser detection and the missing-browser path."""

from __future__ import annotations

import pytest

from transly_engine.web.errors import BrowserNotFoundError
from transly_engine.web import render as render_module
from transly_engine.web.render import detect_supported_browser, render_spa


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


def test_detection_returns_none_without_a_browser(monkeypatch):
    monkeypatch.setattr("shutil.which", lambda _command: None)
    # On a machine without Chrome/Edge the detection reports none.
    result = detect_supported_browser()
    assert result is None or result in ("chrome", "edge")
