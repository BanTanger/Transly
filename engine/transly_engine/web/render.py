"""Isolated-context SPA rendering.

A static extraction that comes back empty or near-empty is the SPA signal: the
content is populated by JavaScript, so the page must be rendered first. The
renderer launches a *new* browser context through Playwright, reusing an
installed supported system browser (Chrome or Edge) and never attaching
a user profile, storage state or cookie jar. The rendered DOM is then handed
back to the extractor; no original script runs outside that throwaway context.

Playwright is imported lazily; an engine without it (or without a supported
browser) classifies instead of failing with a bare ``ImportError``.
"""

from __future__ import annotations

import shutil
from pathlib import Path

from .errors import BrowserNotFoundError, DependencyError

__all__ = ["detect_supported_browser", "render_spa"]

# Only Chromium channels are driven: Playwright launches Chrome/Edge over CDP,
# which is the real system browser. Safari has no supported CDP channel, so it
# is deliberately absent rather than silently launching Playwright's bundled
# WebKit (a different engine from the user's Safari).
_BROWSER_CANDIDATES = (
    ("chrome", "google-chrome", "chrome", "Google Chrome"),
    ("edge", "msedge", "microsoft-edge", "Microsoft Edge"),
)


def _macos_app_bundle(name: str) -> Path:
    return Path("/Applications") / f"{name}.app"


def detect_supported_browser() -> str | None:
    """Return the channel name of a supported system browser, or ``None``.

    Chromium channels (Chrome, Edge) are supported because Playwright drives
    them headless over CDP; a system with neither returns ``None``.
    """

    for channel, command, _alt, app in _BROWSER_CANDIDATES:
        if shutil.which(command) or shutil.which(_alt):
            return channel
        if _macos_app_bundle(app).is_dir():
            return channel
    return None


_SUPPORTED_CHANNELS = frozenset({"chrome", "edge"})


def render_spa(url: str, *, channel: str | None = None) -> str:
    """Render one URL in a fresh isolated context and return the DOM HTML.

    ``channel`` defaults to the detected system browser. No user profile,
    storage state or cookie is attached; the context is closed before the DOM
    string is returned.
    """

    browser = channel or detect_supported_browser()
    if browser is None or browser not in _SUPPORTED_CHANNELS:
        raise BrowserNotFoundError("no supported system browser is installed")
    try:
        from playwright.sync_api import sync_playwright  # type: ignore[import-not-found]
    except ImportError as error:
        raise DependencyError("playwright is not installed") from error
    try:
        with sync_playwright() as playwright:
            context = playwright.chromium.launch(
                channel=browser, headless=True
            ).new_context()
            try:
                page = context.new_page()
                page.goto(url, wait_until="networkidle", timeout=30_000)
                html = page.content()
            finally:
                context.close()
        return html
    except BrowserNotFoundError:
        raise
    except Exception as error:  # noqa: BLE001 - a launch failure is one outcome
        raise BrowserNotFoundError(f"browser rendering failed: {error}") from error
