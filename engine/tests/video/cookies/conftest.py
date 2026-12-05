"""Shared fixtures for the cookie adapter tests."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.video.cookies import audit

CANARY = "canary-secret-value-8f3a"


@pytest.fixture()
def firefox_db(tmp_path: Path) -> Path:
    db = tmp_path / "cookies.sqlite"
    audit.build_firefox_fixture(db, CANARY, leave_wal=False)
    return db


@pytest.fixture()
def busy_db(tmp_path: Path) -> Path:
    db = tmp_path / "busy" / "cookies.sqlite"
    audit.build_firefox_fixture(db, CANARY, leave_wal=True)
    return db


@pytest.fixture()
def cookies_txt(tmp_path: Path) -> Path:
    path = tmp_path / "cookies.txt"
    audit.build_netscape_fixture(path, CANARY, ".youtube.com")
    return path
