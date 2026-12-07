"""Typed failures of the subtitle capability.

A failure names a stable machine code, the entry that caused it when one exists
and a short human reason. The engine never turns a bad document into an empty
cue list, so a caller can log the code and point the user at the entry.

Codes:

- ``subtitle.encoding``: the local file is not UTF-8; ``entry`` is the cue block
  that contains the first invalid byte;
- ``subtitle.local_entry``: the local file entry was offered a format other than
  the product whitelist (UTF-8 SRT);
- ``subtitle.unsupported_format``: no parser recognises the document;
- ``subtitle.entry.malformed``: a timestamp, header or field line is invalid;
- ``subtitle.entry.invalid_time``: a cue ends before it starts;
- ``subtitle.entry.empty``: a cue has no text;
- ``subtitle.empty``: the document produced no cue at all;
- ``subtitle.reflow.missing_translation``: a source sentence has no translation;
- ``subtitle.qa.<kind>``: an export gate failed (see :mod:`qa`).
"""

from __future__ import annotations

from typing import Iterable

__all__ = ["SubtitleError", "SubtitleQaError"]


class SubtitleError(ValueError):
    """A subtitle document cannot produce valid cues."""

    __slots__ = ("code", "detail", "entry")

    def __init__(self, code: str, detail: str = "", *, entry: int | None = None) -> None:
        self.code = code
        self.detail = detail
        self.entry = entry
        message = code
        if entry is not None:
            message = f"{code} (entry {entry})"
        if detail:
            message = f"{message}: {detail}"
        super().__init__(message)


class SubtitleQaError(SubtitleError):
    """A rendered document failed a hard export gate.

    The issues are carried so a caller can locate every failing cue instead of
    narrowing to the first one. No bytes are produced when this is raised.
    """

    __slots__ = ("issues",)

    def __init__(self, issues: Iterable["object"]) -> None:
        materialised = tuple(issues)
        first = materialised[0] if materialised else None
        entry = getattr(first, "cue_ordinal", None)
        code = getattr(first, "code", "subtitle.qa.failed")
        self.issues = materialised
        detail = "; ".join(
            f"{issue.code}@cue{issue.cue_ordinal}" for issue in materialised[:4]
        )
        if len(materialised) > 4:
            detail = f"{detail}; +{len(materialised) - 4} more"
        super().__init__(code, detail, entry=None if entry is None else entry + 1)
