"""Shared fixtures for the hardsub tests.

The hardsub fixture seam is enabled per-test by pointing
``configure_test_fixtures`` at the shared fixture directory; it is cleared
afterwards so no test leaks a seam into another.
"""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.hardsub import fixtures

FIXTURE_ROOT = Path(__file__).resolve().parents[3] / "tests" / "fixtures" / "hardsub"


@pytest.fixture(autouse=True)
def _reset_fixtures():
    fixtures.configure_test_fixtures(None)
    yield
    fixtures.configure_test_fixtures(None)
