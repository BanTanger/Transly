"""Test-fixture seam configuration.

The synthetic detector and recognizer are a deterministic test seam. They are
enabled only by an explicit engine argument ``--test-fixtures <dir>`` that the
developer driver passes; the product engine never passes it. The inherited
``TRANSLY_OCR_FIXTURE`` environment variable is ignored entirely, so a product
launch with that variable set still runs the real adapter and pauses on missing
weights.

This module is imported lazily by the OCR registration and by the protocol
``main`` argument parser; it imports no inference runtime, so touching it never
loads a weight.
"""

from __future__ import annotations

from pathlib import Path

__all__ = ["configure_test_fixtures", "test_fixtures_dir"]

_TEST_FIXTURES_DIR: Path | None = None


def configure_test_fixtures(directory: Path | str | None) -> None:
    """Set (or clear) the fixture directory for the synthetic detector seam."""

    global _TEST_FIXTURES_DIR
    _TEST_FIXTURES_DIR = Path(directory) if directory else None


def test_fixtures_dir() -> Path | None:
    """The configured fixture directory, or ``None`` in a product engine."""

    return _TEST_FIXTURES_DIR
