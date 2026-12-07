"""Value types for the web extraction result.

The extraction produces a flat, ordered list of :class:`WebUnit` values; each
unit is one translatable or structural item (heading, sentence/paragraph, list
item, quote, code block, table cell or image) with a stable ``dom_path`` that
locates it in the source DOM. The order is the reading order and the image
position is the unit's ordinal in that order, matching the ``DocumentExport``
shape in `docs/design/15-data-model.md`.
"""

from __future__ import annotations

import urllib.parse
from dataclasses import dataclass, field

__all__ = [
    "WebDocument",
    "WebLink",
    "WebUnit",
    "redact_query",
]


def redact_query(url: str) -> str:
    """Return ``url`` with its query and fragment removed.

    A signed or session-token image URL carries a query that is only valid for
    the page's own fetch; persisting it verbatim would store an expiring
    credential. The download uses the full URL, but every persisted form
    (``image_src``, the ``fetch_images`` ``src`` and ``links[].href``) keeps only
    the durable base. A retained body link is not re-fetched, so its query is
    dropped too: design 15 §2.4 keeps the target, never its parameters.
    """

    if not url:
        return url
    parts = urllib.parse.urlsplit(url)
    return urllib.parse.urlunsplit((parts.scheme, parts.netloc, parts.path, "", ""))


# Closed unit kinds; the same set as SegmentKind minus `bubble`.
KINDS = frozenset(
    {
        "heading",
        "paragraph",
        "list_item",
        "quote",
        "code",
        "table_cell",
        "image",
    }
)


@dataclass(frozen=True, slots=True)
class WebLink:
    """One anchor inside a text unit, with its position-independent target."""

    href: str
    text: str


@dataclass(frozen=True, slots=True)
class WebUnit:
    """One ordered extraction unit.

    ``text`` is the source text to translate; for an image it is the alt text
    (possibly empty) and the unit is structural rather than translatable.
    ``dom_path`` is the DOM provenance, for example ``body/article/p[2]``.
    """

    ordinal: int
    kind: str
    text: str
    dom_path: str
    level: int | None = None
    list_ordered: bool | None = None
    list_index: int | None = None
    row: int | None = None
    column: int | None = None
    image_src: str | None = None
    image_alt: str | None = None
    image_title: str | None = None
    links: tuple[WebLink, ...] = field(default_factory=tuple)

    def as_dict(self) -> dict:
        payload: dict = {
            "ordinal": self.ordinal,
            "kind": self.kind,
            "text": self.text,
            "dom_path": self.dom_path,
        }
        if self.level is not None:
            payload["level"] = self.level
        if self.list_ordered is not None:
            payload["list_ordered"] = self.list_ordered
        if self.list_index is not None:
            payload["list_index"] = self.list_index
        if self.row is not None:
            payload["row"] = self.row
        if self.column is not None:
            payload["column"] = self.column
        if self.image_src is not None:
            payload["image_src"] = redact_query(self.image_src)
        if self.image_alt is not None:
            payload["image_alt"] = self.image_alt
        if self.image_title is not None:
            payload["image_title"] = self.image_title
        if self.links:
            payload["links"] = [
                {"href": redact_query(link.href), "text": link.text}
                for link in self.links
            ]
        return payload


@dataclass(frozen=True, slots=True)
class WebDocument:
    """The extraction result for one page: metadata plus ordered units."""

    url: str
    title: str
    language: str
    units: tuple[WebUnit, ...]
    rendered: bool = False
    author: str | None = None
    site_name: str | None = None
    description: str | None = None
    published_at: str | None = None

    @property
    def ordered_units(self) -> tuple[WebUnit, ...]:
        return tuple(sorted(self.units, key=lambda unit: unit.ordinal))

    def as_dict(self) -> dict:
        return {
            "url": self.url,
            "title": self.title,
            "language": self.language,
            "rendered": self.rendered,
            "author": self.author,
            "site_name": self.site_name,
            "description": self.description,
            "published_at": self.published_at,
            "units": [unit.as_dict() for unit in self.ordered_units],
        }
