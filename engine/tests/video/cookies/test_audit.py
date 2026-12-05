"""Canary-leak scanner: four terminal paths, zero disk hits, no copies."""

from __future__ import annotations

import json
from pathlib import Path

from transly_engine.video.cookies.audit import run_audit

CANARY = "canary-leak-sentinel-42"


def test_four_paths_all_run_with_zero_canary_hits(tmp_path: Path) -> None:
    app_root = tmp_path / "app"
    browser_home = tmp_path / "browser"
    report = run_audit(
        canary=CANARY,
        app_root=app_root,
        browser_home=browser_home,
        label="host",
    )

    assert report.canary_hits == []
    assert [path["outcome"] for path in report.paths] == [
        "succeeded",
        "failed",
        "cancelled",
        "crashed",
    ]
    assert report.paths[1]["error"] == "VL_COOKIE_SNAPSHOT_BUSY"


def test_failure_path_classifies_non_empty_wal(tmp_path: Path) -> None:
    report = run_audit(
        canary=CANARY,
        app_root=tmp_path / "app",
        browser_home=tmp_path / "browser",
    )
    assert report.paths[1]["outcome"] == "failed"


def test_no_file_copy_created(tmp_path: Path) -> None:
    app_root = tmp_path / "app"
    report = run_audit(
        canary=CANARY,
        app_root=app_root,
        browser_home=tmp_path / "browser",
    )
    # The app output area is empty before and after: no Cookie DB or Local State
    # copy was written by any path.
    assert report.manifest_before == {}
    assert report.manifest_after == {}
    # Every recorded access was a read of the fixture sources.
    assert all(access["mode"] == "read" for access in report.file_accesses)


def test_evidence_report_never_contains_canary(tmp_path: Path) -> None:
    report = run_audit(
        canary=CANARY,
        app_root=tmp_path / "app",
        browser_home=tmp_path / "browser",
    )
    payload = json.dumps(report.as_dict(), indent=2, sort_keys=True)
    assert CANARY not in payload
