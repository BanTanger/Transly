"""In-memory SQLite snapshot of a browser cookie database.

Replaces yt-dlp's ``_open_database_copy`` (which copies the source database to a
temporary file on disk). This module reads the source bytes once, re-checks the
stat identity around the read so a changing snapshot is rejected, rejects any
non-empty WAL, and deserialises the image into ``:memory:``. It never opens a
write connection to the source and never writes the image to disk.

The caller still uses the browser profile location and decryption of the locked
yt-dlp; only the disk-copy step is replaced.
"""

from __future__ import annotations

import os
import sqlite3
from dataclasses import dataclass
from os import PathLike
from pathlib import Path

from .errors import CookieError, VideoLinkError

MAX_DATABASE_BYTES = 256 * 1024 * 1024  # 256 MiB
SQLITE_HEADER = b"SQLite format 3\x00"
# Bytes 18..20 of the SQLite header are the file-format read/write version. A WAL
# database marks these 2 (write=WAL); ``sqlite3`` refuses to ``deserialize`` an
# image still marked WAL. Rewriting both to 1 tells the reader the image is a
# complete, self-contained rollback-mode database.
WAL_FORMAT_WRITE_VERSION = b"\x02\x02"
ROLLBACK_FORMAT_VERSION = b"\x01\x01"


@dataclass(frozen=True, slots=True)
class SourceIdentity:
    """The identity a stable snapshot must keep across the read."""

    device: int
    inode: int
    size: int
    mtime_ns: int


def source_identity(path: Path) -> SourceIdentity:
    stat = path.stat()
    return SourceIdentity(
        device=stat.st_dev,
        inode=stat.st_ino,
        size=stat.st_size,
        mtime_ns=stat.st_mtime_ns,
    )


def _wal_path(source: Path) -> Path:
    return source.with_name(source.name + "-wal")


def assert_source_is_current_user_browser_database(source: Path) -> None:
    """Refuse a cookie database that is not owned by the current OS user.

    The product only reads the current user's own default profile directory
    (docs/design/18-video-link.md §浏览器支持矩阵); a database owned by another
    account must never be read. On POSIX this compares the file's ``st_uid``
    with the effective uid. On Windows there is no cheap ownership check, so the
    fixed current-user profile path resolution is the boundary.
    """
    if os.name != "posix":
        return
    try:
        owner = source.stat().st_uid
        current = os.geteuid()
    except (AttributeError, OSError):
        return
    if owner != current:
        raise CookieError(
            VideoLinkError.BROWSER_NOT_FOUND,
            detail="cookie database is not owned by the current user",
        )


def assert_wal_absent_or_empty(source: Path) -> None:
    """Reject a non-empty ``-wal`` side file.

    A non-empty WAL means the browser has un-checkpointed writes; reading only
    the main file would silently drop the newest cookies. The caller must ask
    the user to fully quit the browser. An absent or zero-length WAL is fine.
    """
    wal = _wal_path(source)
    if wal.exists() and wal.stat().st_size > 0:
        raise CookieError(
            VideoLinkError.COOKIE_SNAPSHOT_BUSY,
            detail="non-empty WAL; the browser is still writing",
        )


def rewrite_wal_header(image: bytes) -> bytes:
    """Return ``image`` with the SQLite WAL mode header rewritten to rollback.

    A database still marked WAL (header write version 2) cannot be safely
    deserialised on its own, because its newest pages may live in the ``-wal``
    side file. After the caller has confirmed the WAL is empty, rewriting the
    version to 1 tells ``deserialize`` the image is a complete rollback
    database.
    """
    if len(image) < 20 or image[18:20] != WAL_FORMAT_WRITE_VERSION:
        return image
    return image[:18] + ROLLBACK_FORMAT_VERSION + image[20:]


def open_cookie_database_memory(
    source_path: str | PathLike[str],
) -> sqlite3.Connection:
    """Read one cookie database into a query-only in-memory connection.

    Raises :class:`CookieError` with ``COOKIE_DATABASE_TOO_LARGE`` when the
    source exceeds 256 MiB, and ``COOKIE_SNAPSHOT_BUSY`` for a non-empty WAL, a
    source that changed during the read, an invalid header, or a failed
    integrity check. Returns the connection so callers can run ``SELECT``; it is
    ``query_only`` and cannot write anywhere.
    """
    source = Path(source_path)
    if not source.is_file():
        raise CookieError(
            VideoLinkError.BROWSER_NOT_FOUND,
            detail="cookie database is not a regular file",
        )
    assert_source_is_current_user_browser_database(source)
    if source.stat().st_size > MAX_DATABASE_BYTES:
        raise CookieError(
            VideoLinkError.COOKIE_DATABASE_TOO_LARGE,
            detail="cookie database exceeds 256 MiB",
        )

    assert_wal_absent_or_empty(source)
    before = source_identity(source)
    try:
        data = source.read_bytes()
    except OSError as error:
        raise CookieError(
            VideoLinkError.COOKIE_SNAPSHOT_BUSY,
            detail=f"read failed: {type(error).__name__}",
        ) from error
    after = source_identity(source)
    if before != after:
        raise CookieError(
            VideoLinkError.COOKIE_SNAPSHOT_BUSY,
            detail="source changed during the read",
        )
    assert_wal_absent_or_empty(source)

    if data[: len(SQLITE_HEADER)] != SQLITE_HEADER:
        raise CookieError(
            VideoLinkError.COOKIE_SNAPSHOT_BUSY,
            detail="source is not a SQLite database",
        )

    image = bytearray(rewrite_wal_header(data))

    connection = sqlite3.connect(":memory:")
    try:
        connection.deserialize(bytes(image))
        connection.execute("PRAGMA temp_store=MEMORY")
        connection.execute("PRAGMA query_only=ON")
        (result,) = connection.execute("PRAGMA quick_check").fetchone()
        if result != "ok":
            raise CookieError(
                VideoLinkError.COOKIE_SNAPSHOT_BUSY,
                detail="SQLite integrity check failed",
            )
    except sqlite3.Error as error:
        raise CookieError(
            VideoLinkError.COOKIE_SNAPSHOT_BUSY,
            detail="schema parse failed",
        ) from error
    return connection


__all__ = [
    "MAX_DATABASE_BYTES",
    "SourceIdentity",
    "assert_source_is_current_user_browser_database",
    "assert_wal_absent_or_empty",
    "open_cookie_database_memory",
    "rewrite_wal_header",
    "source_identity",
]
