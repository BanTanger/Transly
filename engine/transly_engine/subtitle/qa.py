"""Subtitle QA gates from docs/design/17-eval.md.

The numbers are product acceptance limits, not hints: a document that breaks one
of them is refused by the exporter instead of being written with a warning. Text
is never truncated to make a gate pass; the report names the cue and the gate so
a caller can fix the translation or the timing.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Iterable, Sequence

from .errors import SubtitleQaError
from .model import CueSettings

__all__ = ["QaIssue", "QaReport", "check_document", "require_valid"]

MAX_LINES = 2


@dataclass(frozen=True, slots=True)
class QaIssue:
    code: str
    cue_ordinal: int
    detail: str


@dataclass(frozen=True, slots=True)
class QaReport:
    issues: tuple[QaIssue, ...]

    @property
    def ok(self) -> bool:
        return not self.issues

    def codes(self) -> tuple[str, ...]:
        return tuple(issue.code for issue in self.issues)


def _text(cue: object) -> str:
    lines = getattr(cue, "lines", ())
    return "\n".join(getattr(line, "text", line) for line in lines)


def check_document(cues: Sequence[object], settings: CueSettings) -> QaReport:
    """Check every cue against the hard limits.

    Cues are any objects with ``start_ms``, ``end_ms`` and ``lines``; both source
    cues and reflowed target cues qualify.
    """

    issues: list[QaIssue] = []
    previous_end: int | None = None
    for ordinal, cue in enumerate(cues):
        start = int(getattr(cue, "start_ms"))
        end = int(getattr(cue, "end_ms"))
        text = _text(cue)
        if end <= start or start < 0:
            issues.append(QaIssue("subtitle.qa.invalid_time", ordinal, f"{start}..{end}"))
            previous_end = end
            continue
        if previous_end is not None and start < previous_end + settings.gap_ms:
            issues.append(
                QaIssue(
                    "subtitle.qa.overlap",
                    ordinal,
                    f"starts {start}ms before {previous_end}ms + {settings.gap_ms}ms gap",
                )
            )
        previous_end = end
        duration = end - start
        if duration < settings.min_duration_ms:
            issues.append(
                QaIssue("subtitle.qa.duration_low", ordinal, f"{duration}ms")
            )
        if duration > settings.max_duration_ms:
            issues.append(
                QaIssue("subtitle.qa.duration_high", ordinal, f"{duration}ms")
            )
        lines = [getattr(line, "text", line) for line in getattr(cue, "lines", ())]
        if not any(line.strip() for line in lines):
            issues.append(QaIssue("subtitle.qa.empty", ordinal, "no text"))
            continue
        if len(lines) > MAX_LINES:
            issues.append(
                QaIssue("subtitle.qa.line_count", ordinal, f"{len(lines)} lines")
            )
        for line in lines:
            if len(line) > settings.max_line_chars:
                issues.append(
                    QaIssue(
                        "subtitle.qa.line_length",
                        ordinal,
                        f"{len(line)} > {settings.max_line_chars}",
                    )
                )
                break
        visible = "".join(text.split())
        cps = len(visible) / (duration / 1000)
        if cps > settings.cps_limit:
            issues.append(
                QaIssue(
                    "subtitle.qa.cps",
                    ordinal,
                    f"{cps:.1f} > {settings.cps_limit:.1f}",
                )
            )
    return QaReport(tuple(issues))


def require_valid(cues: Iterable[object], settings: CueSettings) -> None:
    """Raise :class:`SubtitleQaError` with every issue when a gate fails."""

    report = check_document(tuple(cues), settings)
    if not report.ok:
        raise SubtitleQaError(report.issues)
