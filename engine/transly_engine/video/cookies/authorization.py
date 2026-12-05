"""Single-Job file-grant authorization handle for the cookies.txt import.

The Rust picker issues a one-time read-only grant (T06). The Python worker
binds that grant to the current Job id and generation, opens the file exactly
once, and invalidates the grant on cancel or completion. A grant can never be
reused by another Job or a newer generation, and the grant path never leaves the
worker.
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

from .errors import AuthorizationError


@dataclass(slots=True)
class _Grant:
    job_id: str
    generation: int
    path: Path
    consumed: bool = False


class FileAuthorization:
    """Tracks one-time read-only grants bound to a single Job and generation.

    The grant identifier is opaque (it originates from the Rust picker); only
    the ``job_id``/``generation`` binding and the open-once rule are enforced
    here. Paths are stored for the worker's own open call and never logged.
    """

    def __init__(self) -> None:
        self._grants: dict[str, _Grant] = {}

    def register(
        self,
        grant_id: str,
        job_id: str,
        generation: int,
        path: str | os.PathLike[str],
    ) -> None:
        self._grants[grant_id] = _Grant(job_id=job_id, generation=generation, path=Path(path))

    def open(self, grant_id: str, job_id: str, generation: int) -> BinaryIO:
        """Open the granted file read-only, once, for the matching Job.

        Raises :class:`AuthorizationError` with ``grant_unknown``,
        ``grant_mismatch``, ``grant_reused`` or ``grant_revoked``. The returned
        handle must be closed by the caller; the grant is consumed immediately
        so a second ``open`` always fails.
        """
        grant = self._grants.get(grant_id)
        if grant is None:
            raise AuthorizationError("grant_unknown", detail="grant id is not registered")
        if grant.job_id != job_id or grant.generation != generation:
            raise AuthorizationError(
                "grant_mismatch",
                detail="grant does not belong to this job and generation",
            )
        if grant.consumed:
            raise AuthorizationError("grant_reused", detail="grant was already used")
        grant.consumed = True
        try:
            return grant.path.open("rb")
        except OSError as error:
            raise AuthorizationError(
                "grant_revoked",
                detail="granted file is no longer readable",
            ) from error

    def revoke_job(self, job_id: str) -> None:
        """Invalidate every grant issued to ``job_id`` (cancel/cleanup)."""
        for grant_id, grant in list(self._grants.items()):
            if grant.job_id == job_id:
                del self._grants[grant_id]

    def __len__(self) -> int:
        return len(self._grants)


__all__ = ["AuthorizationError", "FileAuthorization"]
