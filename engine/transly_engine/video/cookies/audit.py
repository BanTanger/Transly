"""Canary-leak scanner for the cookie reading adapters.

Drives the four terminal paths (success, failure, cancel, crash) against fixture
browser databases and cookies.txt files seeded with a unique canary value, then
scans the app directory, logs, IPC transcript and export directory for that
canary. It also snapshots the app-root manifest before and after, so the audit
can prove no Cookie DB or Local State copy was created by any path.

The canary value is never written by this module; it only appears inside the
fixture source files (which live outside the app root) and in memory. The
evidence report records paths and outcomes but never the canary itself.

Run directly with ``python -m transly_engine.video.cookies.audit``.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sqlite3
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from . import netscape, snapshot
from .authorization import FileAuthorization
from .errors import AuthorizationError, CookieError, VideoLinkError

_APP_SUBDIRS = ("app", "logs", "ipc", "exports")
_SQLITE_HEADER = b"SQLite format 3\x00"


@dataclass(slots=True)
class AuditReport:
    label: str
    canary_hits: list[str]
    paths: list[dict[str, str]]
    manifest_before: dict[str, str]
    manifest_after: dict[str, str]
    file_accesses: list[dict[str, str]]

    def as_dict(self) -> dict[str, Any]:
        return asdict(self)


def build_firefox_fixture(db_path: Path, canary: str, *, leave_wal: bool) -> None:
    """Create a Firefox-style ``cookies.sqlite`` with the canary in a cookie value.

    The database is created in WAL mode so the snapshot adapter's rollback-mode
    header rewrite is exercised. ``leave_wal`` leaves a non-empty ``-wal`` side
    file behind, simulating an un-checkpointed browser session.
    """
    db_path.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(db_path)
    connection.execute("PRAGMA journal_mode=WAL")
    connection.execute(
        "CREATE TABLE moz_cookies ("
        "id INTEGER PRIMARY KEY, host TEXT, name TEXT, value TEXT, "
        "path TEXT, expiry INTEGER, isSecure INTEGER)"
    )
    connection.execute(
        "INSERT INTO moz_cookies (host, name, value, path, expiry, isSecure) "
        "VALUES (?, ?, ?, ?, ?, ?)",
        (".youtube.com", "SID", canary, "/", 0, 0),
    )
    connection.commit()
    if not leave_wal:
        connection.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    connection.close()
    wal_path = db_path.with_name(db_path.name + "-wal")
    if leave_wal:
        # A live browser leaves un-checkpointed frames in the ``-wal`` side file.
        # SQLite auto-checkpoints on a clean close, so write a non-empty side
        # file explicitly to model the running-browser state the adapter rejects.
        wal_path.write_bytes(b"\x00" * 4096)
    else:
        _truncate_or_remove(wal_path)


def _truncate_or_remove(path: Path) -> None:
    if path.exists():
        try:
            path.unlink()
        except OSError:
            path.write_bytes(b"")


def build_netscape_fixture(path: Path, canary: str, domain: str) -> None:
    """Write a valid Netscape cookies.txt with the canary as the cookie value."""
    path.parent.mkdir(parents=True, exist_ok=True)
    line = "\t".join([domain, "TRUE", "/", "FALSE", "0", "SID", canary])
    path.write_text(f"# Netscape HTTP Cookie File\n{line}\n", encoding="utf-8")


def manifest(root: Path) -> dict[str, str]:
    """Relative path -> sha256 for every file under ``root``."""
    result: dict[str, str] = {}
    if not root.exists():
        return result
    for path in sorted(root.rglob("*")):
        if path.is_file():
            rel = path.relative_to(root).as_posix()
            result[rel] = hashlib.sha256(path.read_bytes()).hexdigest()
    return result


def scan_canary(root: Path, canary: bytes) -> list[str]:
    """Return the relative paths under ``root`` whose bytes contain ``canary``."""
    hits: list[str] = []
    if not root.exists():
        return hits
    for path in sorted(root.rglob("*")):
        if path.is_file():
            try:
                if canary in path.read_bytes():
                    hits.append(path.relative_to(root).as_posix())
            except OSError:
                continue
    return hits


def _path_success(
    db_path: Path,
    tracker: FileAccessTracker,
    canary: bytes,
) -> dict[str, str]:
    connection = snapshot.open_cookie_database_memory(db_path)
    tracker.record_read(db_path)
    try:
        (value,) = connection.execute(
            "SELECT value FROM moz_cookies WHERE name = 'SID'"
        ).fetchone()
        assert value.encode() == canary, "snapshot did not read the canary"
    finally:
        connection.close()
    return {"outcome": "succeeded", "error": ""}


def _path_failure(db_path: Path, tracker: FileAccessTracker) -> dict[str, str]:
    try:
        snapshot.open_cookie_database_memory(db_path)
    except CookieError as error:
        assert error.code is VideoLinkError.COOKIE_SNAPSHOT_BUSY
        return {"outcome": "failed", "error": error.code.value}
    raise AssertionError("non-empty WAL was not rejected")


def _path_cancel(
    cookies_path: Path,
    tracker: FileAccessTracker,
    canary: bytes,
) -> dict[str, str]:
    authorization = FileAuthorization()
    job_id = "11111111-1111-1111-1111-111111111111"
    authorization.register("grant-1", job_id, 1, cookies_path)
    handle = authorization.open("grant-1", job_id, 1)
    tracker.record_read(cookies_path)
    try:
        data = handle.read()
        jar = netscape.import_cookie_jar(data, "https://www.youtube.com/watch?v=x")
        assert any(c.value.encode() == canary for c in jar)
    finally:
        handle.close()
    authorization.revoke_job(job_id)  # cancel invalidates the grant
    try:
        authorization.open("grant-1", job_id, 1)
    except AuthorizationError as error:
        assert error.kind == "grant_unknown"
        return {"outcome": "cancelled", "error": ""}
    raise AssertionError("cancelled grant is still usable")


def _path_crash(db_path: Path, tracker: FileAccessTracker) -> dict[str, str]:
    connection = snapshot.open_cookie_database_memory(db_path)
    tracker.record_read(db_path)
    try:
        connection.execute("SELECT value FROM moz_cookies WHERE name = 'SID'")
        raise RuntimeError("simulated worker crash")
    finally:
        connection.close()


class FileAccessTracker:
    """Records every source file the adapters opened for reading."""

    def __init__(self) -> None:
        self.accesses: list[dict[str, str]] = []

    def record_read(self, path: Path) -> None:
        self.accesses.append({"path": str(path), "mode": "read"})


def run_audit(
    *,
    canary: str,
    app_root: Path,
    browser_home: Path,
    label: str = "host",
) -> AuditReport:
    canary_bytes = canary.encode("utf-8")
    for subdir in _APP_SUBDIRS:
        (app_root / subdir).mkdir(parents=True, exist_ok=True)

    before = manifest(app_root)

    db_clean = browser_home / "cookies.sqlite"
    db_busy = browser_home / "busy" / "cookies.sqlite"
    cookies_txt = browser_home / "cookies.txt"
    build_firefox_fixture(db_clean, canary, leave_wal=False)
    build_firefox_fixture(db_busy, canary, leave_wal=True)
    build_netscape_fixture(cookies_txt, canary, ".youtube.com")

    tracker = FileAccessTracker()
    paths = [
        _path_success(db_clean, tracker, canary_bytes),
        _path_failure(db_busy, tracker),
        _path_cancel(cookies_txt, tracker, canary_bytes),
    ]
    try:
        _path_crash(db_clean, tracker)
    except RuntimeError:
        paths.append({"outcome": "crashed", "error": ""})

    after = manifest(app_root)
    canary_hits = scan_canary(app_root, canary_bytes)

    return AuditReport(
        label=label,
        canary_hits=canary_hits,
        paths=paths,
        manifest_before=before,
        manifest_after=after,
        file_accesses=tracker.accesses,
    )


def _write_evidence(report: AuditReport, evidence_dir: Path) -> Path:
    evidence_dir.mkdir(parents=True, exist_ok=True)
    target = evidence_dir / f"{report.label}.json"
    target.write_text(
        json.dumps(report.as_dict(), indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return target


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="transly_engine.video.cookies.audit")
    parser.add_argument("--canary-file", required=True, help="file holding the unique canary")
    parser.add_argument("--app-root", required=True, help="Transly app dir/logs/ipc/exports root")
    parser.add_argument("--browser-home", help="fixture browser profile (default: <app-root>-browser)")
    parser.add_argument("--evidence", required=True, help="directory for the evidence report")
    parser.add_argument("--label", default="host", help="evidence report label")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    canary = Path(args.canary_file).read_text(encoding="utf-8").strip()
    app_root = Path(args.app_root)
    browser_home = Path(args.browser_home) if args.browser_home else app_root.with_name(
        app_root.name + "-browser"
    )
    report = run_audit(
        canary=canary,
        app_root=app_root,
        browser_home=browser_home,
        label=args.label,
    )
    evidence_path = _write_evidence(report, Path(args.evidence))
    print(f"label={report.label}")
    print(f"canary_hits={len(report.canary_hits)}")
    print(f"paths={len(report.paths)}")
    print(f"evidence={evidence_path}")
    if report.canary_hits:
        return 1
    if len(report.paths) != 4:
        return 2
    return 0


if __name__ == "__main__":  # pragma: no cover
    sys.exit(main())


__all__ = [
    "AuditReport",
    "FileAccessTracker",
    "build_firefox_fixture",
    "build_netscape_fixture",
    "main",
    "manifest",
    "run_audit",
    "scan_canary",
]
