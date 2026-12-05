"""Single-Job file grant: use-once, mismatch, revoke."""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.video.cookies import AuthorizationError, FileAuthorization

JOB_A = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"
JOB_B = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"


@pytest.fixture()
def grant_file(tmp_path: Path) -> Path:
    path = tmp_path / "cookies.txt"
    path.write_text("# Netscape HTTP Cookie File\n", encoding="utf-8")
    return path


def _register(
    auth: FileAuthorization, grant_id: str, job_id: str, path: Path, generation: int = 1
) -> None:
    auth.register(grant_id, job_id, generation, path)


def test_open_reads_file_once(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "g1", JOB_A, grant_file)
    handle = auth.open("g1", JOB_A, 1)
    assert handle.readline().startswith(b"# Netscape")
    handle.close()


def test_open_twice_rejected(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "g1", JOB_A, grant_file)
    auth.open("g1", JOB_A, 1).close()
    with pytest.raises(AuthorizationError) as error:
        auth.open("g1", JOB_A, 1)
    assert error.value.kind == "grant_reused"


def test_cross_job_grant_rejected(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "g1", JOB_A, grant_file)
    with pytest.raises(AuthorizationError) as error:
        auth.open("g1", JOB_B, 1)
    assert error.value.kind == "grant_mismatch"


def test_wrong_generation_rejected(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "g1", JOB_A, grant_file)
    with pytest.raises(AuthorizationError) as error:
        auth.open("g1", JOB_A, 2)
    assert error.value.kind == "grant_mismatch"


def test_unknown_grant_rejected() -> None:
    auth = FileAuthorization()
    with pytest.raises(AuthorizationError) as error:
        auth.open("missing", JOB_A, 1)
    assert error.value.kind == "grant_unknown"


def test_revoke_invalidates_grant(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "g1", JOB_A, grant_file)
    auth.revoke_job(JOB_A)
    assert len(auth) == 0
    with pytest.raises(AuthorizationError) as error:
        auth.open("g1", JOB_A, 1)
    assert error.value.kind == "grant_unknown"


def test_revoke_only_affects_its_job(grant_file: Path) -> None:
    auth = FileAuthorization()
    _register(auth, "ga", JOB_A, grant_file)
    _register(auth, "gb", JOB_B, grant_file)
    auth.revoke_job(JOB_A)
    assert len(auth) == 1
    assert auth.open("gb", JOB_B, 1).readable()
