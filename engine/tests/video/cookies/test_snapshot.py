"""In-memory snapshot: WAL and stat-change rejection, header rewrite, read path."""

from __future__ import annotations

import os
from pathlib import Path

import pytest

from transly_engine.video.cookies import (
    CookieError,
    VideoLinkError,
    open_cookie_database_memory,
)
from transly_engine.video.cookies import snapshot as snap


def test_rewrite_wal_header_patches_only_wal_image() -> None:
    header = b"SQLite format 3\x00" + b"\x00" * 16
    wal_image = header[:18] + b"\x02\x02" + header[20:]
    rollback_image = header[:18] + b"\x01\x01" + header[20:]

    patched = snap.rewrite_wal_header(wal_image)
    assert patched[18:20] == b"\x01\x01"
    assert patched[:18] == wal_image[:18]
    assert patched[20:] == wal_image[20:]

    # A rollback-mode image is returned unchanged.
    assert snap.rewrite_wal_header(rollback_image) == rollback_image


def test_snapshot_reads_cookie_value(firefox_db: Path, tmp_path: Path) -> None:
    connection = open_cookie_database_memory(firefox_db)
    try:
        (value,) = connection.execute(
            "SELECT value FROM moz_cookies WHERE name = 'SID'"
        ).fetchone()
    finally:
        connection.close()
    assert value == "canary-secret-value-8f3a"


def test_snapshot_is_query_only(firefox_db: Path) -> None:
    connection = open_cookie_database_memory(firefox_db)
    try:
        (mode,) = connection.execute("PRAGMA query_only").fetchone()
    finally:
        connection.close()
    assert mode == 1


def test_snapshot_rejects_non_empty_wal(busy_db: Path) -> None:
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(busy_db)
    assert error.value.code is VideoLinkError.COOKIE_SNAPSHOT_BUSY


def test_snapshot_rejects_stat_change(firefox_db: Path, monkeypatch) -> None:
    real_identity = snap.source_identity
    calls = 0

    def changing_identity(path: Path) -> snap.SourceIdentity:
        nonlocal calls
        ident = real_identity(path)
        calls += 1
        if calls > 1:
            ident = snap.SourceIdentity(
                ident.device, ident.inode, ident.size, ident.mtime_ns + 1
            )
        return ident

    monkeypatch.setattr(snap, "source_identity", changing_identity)
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(firefox_db)
    assert error.value.code is VideoLinkError.COOKIE_SNAPSHOT_BUSY


def test_snapshot_rejects_oversized_database(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setattr(snap, "MAX_DATABASE_BYTES", 4)
    source = tmp_path / "big.sqlite"
    source.write_bytes(b"x" * 10)
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(source)
    assert error.value.code is VideoLinkError.COOKIE_DATABASE_TOO_LARGE


def test_snapshot_rejects_invalid_header(tmp_path: Path) -> None:
    source = tmp_path / "not-sqlite.sqlite"
    source.write_bytes(b"this is not a sqlite database at all")
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(source)
    assert error.value.code is VideoLinkError.COOKIE_SNAPSHOT_BUSY


def test_snapshot_rejects_missing_file(tmp_path: Path) -> None:
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(tmp_path / "missing.sqlite")
    assert error.value.code is VideoLinkError.BROWSER_NOT_FOUND


@pytest.mark.skipif(os.name != "posix", reason="ownership check is POSIX-only")
def test_snapshot_accepts_current_user_database(firefox_db: Path) -> None:
    snap.assert_source_is_current_user_browser_database(firefox_db)


@pytest.mark.skipif(os.name != "posix", reason="ownership check is POSIX-only")
def test_snapshot_refuses_other_owner_database(firefox_db: Path, monkeypatch) -> None:
    monkeypatch.setattr(snap.os, "geteuid", lambda: snap.os.stat(firefox_db).st_uid + 1)
    with pytest.raises(CookieError) as error:
        open_cookie_database_memory(firefox_db)
    assert error.value.code is VideoLinkError.BROWSER_NOT_FOUND
