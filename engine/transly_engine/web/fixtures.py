"""Test-fixture seam configuration.

The synthetic resolver, renderer and image downloader are deterministic test
seams enabled only by the explicit engine argument ``--test-fixtures <dir>``
that the developer driver passes; the product engine never passes it. The
inherited ``TRANSLY_WEB_FIXTURE`` environment variable is ignored entirely, so a
product launch with that variable set still runs the real network and browser
paths.

This module imports no network or browser runtime, so touching it never loads
Trafilatura, Playwright or a DNS query.
"""

from __future__ import annotations

from pathlib import Path

__all__ = ["configure_test_fixtures", "test_fixtures_dir"]

_TEST_FIXTURES_DIR: Path | None = None

# A real public anycast address used as the default resolution for fixture
# hosts, so a fixture extraction never needs a real DNS answer. Documentation
# ranges (TEST-NET) are deliberately refused by the validator, so they cannot
# stand in for a public target here.
PUBLIC_FIXTURE_IP = "8.8.8.8"


def configure_test_fixtures(directory: Path | str | None) -> None:
    """Set (or clear) the fixture directory for the synthetic web seam."""

    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    """The configured fixture directory, or ``None`` in a product engine."""

    return _TEST_FIXTURES_DIR
