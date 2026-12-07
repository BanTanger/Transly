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

import os
import shutil
import sys
from pathlib import PureWindowsPath
from typing import Callable, Mapping

from .errors import BrowserNotFoundError, DependencyError

__all__ = ["detect_supported_browser", "render_spa"]

# Only Chromium channels are driven: Playwright launches Chrome/Edge over CDP,
# which is the real system browser. Safari has no supported CDP channel, so it
# is deliberately absent rather than silently launching Playwright's bundled
# WebKit (a different engine from the user's Safari).
_BROWSER_CANDIDATES = (
    ("chrome", ("google-chrome", "google-chrome-stable", "chrome"), "Google Chrome"),
    ("edge", ("microsoft-edge", "microsoft-edge-stable", "msedge"), "Microsoft Edge"),
)

# Windows installers do not add chrome.exe / msedge.exe to PATH, so the
# standard per-machine and per-user install locations are the only reliable
# signal there. The variable name is matched case-insensitively because Windows
# environment names are, while ``os.environ`` preserves the spelling it was set
# with (``ProgramFiles`` vs ``PROGRAMFILES``).
_WINDOWS_INSTALLS = {
    "chrome": (
        ("PROGRAMFILES", r"Google\Chrome\Application\chrome.exe"),
        ("PROGRAMFILES(X86)", r"Google\Chrome\Application\chrome.exe"),
        ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
    ),
    "edge": (
        ("PROGRAMFILES(X86)", r"Microsoft\Edge\Application\msedge.exe"),
        ("PROGRAMFILES", r"Microsoft\Edge\Application\msedge.exe"),
        ("LOCALAPPDATA", r"Microsoft\Edge\Application\msedge.exe"),
    ),
}

_SUPPORTED_CHANNELS = frozenset({"chrome", "edge"})

# The rest of the engine speaks "chrome"/"edge", but Playwright's chromium
# channel for Edge is "msedge" and rejects the shorter name with
# ``Unsupported chromium channel "edge"``. Chrome keeps its own name.
_PLAYWRIGHT_CHANNELS = {"chrome": "chrome", "edge": "msedge"}

Which = Callable[[str], "str | None"]
Exists = Callable[[str], bool]


def _windows_environ(environ: Mapping[str, str], name: str) -> str | None:
    """Read a Windows environment variable with case-insensitive name matching."""

    wanted = name.lower()
    for key, value in environ.items():
        if key.lower() == wanted:
            return value
    return None


def detect_supported_browser(
    *,
    system: str | None = None,
    which: Which | None = None,
    exists: Exists | None = None,
    environ: Mapping[str, str] | None = None,
) -> str | None:
    """Return the channel name of a supported system browser, or ``None``.

    Chromium channels (Chrome, Edge) are supported because Playwright drives
    them headless over CDP; a system with neither returns ``None``. Detection
    checks ``PATH`` everywhere, the macOS application bundle on macOS and the
    standard installer locations on Windows, where the executables are not on
    ``PATH``. The seams default to the real system and exist so the resolution
    is testable on a fake filesystem.
    """

    system = sys.platform if system is None else system
    which = shutil.which if which is None else which
    exists = os.path.exists if exists is None else exists
    environ = os.environ if environ is None else environ
    for channel, commands, app in _BROWSER_CANDIDATES:
        if any(which(command) for command in commands):
            return channel
        if system == "darwin" and exists(f"/Applications/{app}.app"):
            return channel
        if system.startswith("win"):
            for variable, relative in _WINDOWS_INSTALLS[channel]:
                folder = _windows_environ(environ, variable)
                if not folder:
                    continue
                candidate = PureWindowsPath(folder, *relative.split("\\"))
                if exists(str(candidate)):
                    return channel
    return None


def render_spa(url: str, *, channel: str | None = None) -> str:
    """Render one URL in a fresh isolated context and return the DOM HTML.

    ``channel`` defaults to the detected system browser and names the engine's
    browser ("chrome" or "edge"); it is mapped to Playwright's chromium channel
    name before launch. No user profile, storage state or cookie is attached;
    the context is closed before the DOM string is returned.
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
                channel=_PLAYWRIGHT_CHANNELS[browser], headless=True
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
