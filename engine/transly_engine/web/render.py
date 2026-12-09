"""Isolated-context SPA rendering with the system browser.

A static extraction that comes back empty or near-empty is the SPA signal: the
content is populated by JavaScript, so the page must be rendered first. The
renderer launches the *installed* Chrome or Edge in a throwaway profile, waits
for the document and its late content, and returns the rendered DOM. No user
profile, storage state or cookie jar is ever attached, and no browser or driver
is shipped with the package.

Chromium's built-in headless capture is driven through the DevTools Protocol
(:mod:`transly_engine.web.cdp`); ``--dump-dom`` is deliberately not used
because its ``--virtual-time-budget`` never returns on pages with a pending
network request (observed on react.dev, 60 s, no output).
"""

from __future__ import annotations

import os
import shutil
import sys
from dataclasses import dataclass
from pathlib import PureWindowsPath
from typing import Callable, Mapping

from . import cdp
from .errors import BrowserNotFoundError

__all__ = ["Browser", "detect_supported_browser", "locate_browser", "render_spa"]

# Only Chromium channels are driven, because the DevTools Protocol is what the
# renderer speaks. Safari has no such endpoint, so it is deliberately absent
# rather than silently rendering with a different engine than the user's.
_BROWSER_CANDIDATES = (
    (
        "chrome",
        ("google-chrome", "google-chrome-stable", "chrome"),
        "Google Chrome",
        r"Google\Chrome\Application\chrome.exe",
    ),
    (
        "edge",
        ("microsoft-edge", "microsoft-edge-stable", "msedge"),
        "Microsoft Edge",
        r"Microsoft\Edge\Application\msedge.exe",
    ),
)

# Windows installers do not add chrome.exe / msedge.exe to PATH, so the
# standard per-machine and per-user install locations are the only reliable
# signal there. The variable name is matched case-insensitively because Windows
# environment names are, while ``os.environ`` preserves the spelling it was set
# with (``ProgramFiles`` vs ``PROGRAMFILES``).
_WINDOWS_INSTALLS = {
    "chrome": ("PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"),
    "edge": ("PROGRAMFILES(X86)", "PROGRAMFILES", "LOCALAPPDATA"),
}

_SUPPORTED_CHANNELS = frozenset(candidate[0] for candidate in _BROWSER_CANDIDATES)

Which = Callable[[str], "str | None"]
Exists = Callable[[str], bool]


@dataclass(frozen=True, slots=True)
class Browser:
    """An installed system browser the renderer can drive."""

    channel: str
    executable: str


def _windows_environ(environ: Mapping[str, str], name: str) -> str | None:
    """Read a Windows environment variable with case-insensitive name matching."""

    wanted = name.lower()
    for key, value in environ.items():
        if key.lower() == wanted:
            return value
    return None


def locate_browser(
    channel: str | None = None,
    *,
    system: str | None = None,
    which: Which | None = None,
    exists: Exists | None = None,
    environ: Mapping[str, str] | None = None,
) -> Browser | None:
    """Return the installed browser for ``channel`` (default: the first found).

    Detection checks ``PATH`` everywhere, the macOS application bundle on macOS
    and the standard installer locations on Windows, where the executables are
    not on ``PATH``. The seams default to the real system and exist so the
    resolution is testable on a fake filesystem.
    """

    system = sys.platform if system is None else system
    which = shutil.which if which is None else which
    exists = os.path.exists if exists is None else exists
    environ = os.environ if environ is None else environ
    for name, commands, app, windows_relative in _BROWSER_CANDIDATES:
        if channel is not None and name != channel:
            continue
        for command in commands:
            found = which(command)
            if found:
                return Browser(channel=name, executable=found)
        if system == "darwin":
            mac_binary = f"/Applications/{app}.app/Contents/MacOS/{app}"
            if exists(mac_binary):
                return Browser(channel=name, executable=mac_binary)
        if system.startswith("win"):
            for variable in _WINDOWS_INSTALLS[name]:
                folder = _windows_environ(environ, variable)
                if not folder:
                    continue
                candidate = str(PureWindowsPath(folder, *windows_relative.split("\\")))
                if exists(candidate):
                    return Browser(channel=name, executable=candidate)
    return None


def detect_supported_browser(
    *,
    system: str | None = None,
    which: Which | None = None,
    exists: Exists | None = None,
    environ: Mapping[str, str] | None = None,
) -> str | None:
    """Return the channel name of a supported system browser, or ``None``."""

    browser = locate_browser(system=system, which=which, exists=exists, environ=environ)
    return browser.channel if browser is not None else None


def render_spa(url: str, *, channel: str | None = None) -> str:
    """Render one URL in a fresh isolated profile and return the DOM HTML.

    ``channel`` names the engine's browser ("chrome" or "edge") and defaults to
    the detected one. The profile is removed before returning, whatever the
    outcome, so a rendered page never outlives the call.
    """

    if channel is not None and channel not in _SUPPORTED_CHANNELS:
        raise BrowserNotFoundError(f"{channel} is not a supported system browser")
    browser = locate_browser(channel)
    if browser is None:
        raise BrowserNotFoundError(
            f"{channel} is not installed" if channel else "no supported system browser is installed"
        )
    profile = cdp.temporary_profile()
    try:
        return cdp.capture(browser.executable, url, profile_dir=profile)
    except cdp.DevToolsError as error:
        raise BrowserNotFoundError(f"browser rendering failed: {error}") from error
    finally:
        shutil.rmtree(profile, ignore_errors=True)
