"""Shared fixtures for the video media tests.

The video seam is enabled per-test by pointing ``configure_test_fixtures`` at
this directory's ``fixtures`` subdirectory; it is cleared afterwards so no test
leaks a fixture seam into another.
"""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.video import fixtures

FIXTURE_ROOT = Path(__file__).resolve().parents[4] / "tests" / "fixtures" / "video"


@pytest.fixture(autouse=True)
def _reset_fixtures():
    fixtures.configure_test_fixtures(None)
    yield
    fixtures.configure_test_fixtures(None)


@pytest.fixture
def store():
    """A fixture media store over the local fixture directory."""

    return fixtures.FixtureMediaStore(FIXTURE_ROOT)
