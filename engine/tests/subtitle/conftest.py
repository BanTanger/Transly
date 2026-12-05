"""Fixtures shared by the subtitle tests."""

from __future__ import annotations

from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[3]
FIXTURE_DIR = REPO_ROOT / "tests" / "fixtures" / "subtitle"


@pytest.fixture(scope="session")
def fixtures() -> Path:
    return FIXTURE_DIR


def read(fixtures: Path, name: str) -> str:
    return (fixtures / name).read_text(encoding="utf-8")
