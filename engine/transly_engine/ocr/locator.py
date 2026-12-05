"""Stable locators for OCR blocks.

A locator must identify the same source text across re-runs even when the
recognized string changes, so a manual reorder or translation is never silently
re-attached to a different bubble. Locators are derived from the layout address
(page, panel, bubble, line), never from the text hash; repeated lines therefore
keep distinct locators.
"""

from __future__ import annotations

__all__ = [
    "EXTRACTOR_VERSION",
    "durable_source_locator",
    "origin_key",
    "page_locator",
]

EXTRACTOR_VERSION = "comic.v1"


def page_locator(page_index: int) -> str:
    """The page component of a durable source locator."""

    return f"comic:page:{page_index}"


def durable_source_locator(
    *,
    page_index: int,
    panel: int,
    bubble: int,
    line: int,
) -> str:
    """A comic layout address: ``comic:page:<page>:panel:<p>:bubble:<b>:line:<l>``.

    The full four-level path matches the ``[page, panel, bubble, line]`` container
    shape in ``docs/design/15-data-model.md`` §2.5.
    """

    return (
        f"comic:page:{page_index}:panel:{panel}:bubble:{bubble}:line:{line}"
    )


def origin_key(locator: str) -> str:
    """The ``extractor_version + ":" + durable_source_locator`` origin key."""

    return f"{EXTRACTOR_VERSION}:{locator}"
