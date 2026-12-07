"""Ordered body-structure extraction with DOM provenance.

The structure extractor is self-contained (stdlib ``html.parser``): it walks the
source DOM in document order and emits one :class:`WebUnit` per heading,
paragraph, list item, quote, code block, table cell and image, skipping
boilerplate (navigation, scripts, styles, forms). Each unit carries a stable
``dom_path`` provenance so the eval adapter can tell a body occurrence from an
identical boilerplate occurrence without guessing from text alone.

Trafilatura is the *body* extractor: ``extract_body`` removes boilerplate and
reads metadata on the real path and is imported lazily so an engine without the
dependency raises :class:`DependencyError` instead of a bare ``ImportError``.
"""

from __future__ import annotations

import re
import urllib.parse
from dataclasses import dataclass, field
from html.parser import HTMLParser

from .errors import DependencyError, ExtractionError
from .types import WebDocument, WebLink, WebUnit

__all__ = ["MIN_OUTPUT_SIZE", "extract_body", "parse_blocks", "struct_to_document"]

MIN_OUTPUT_SIZE = 200

# Block tags map to a unit kind and, for headings, a level. ``cell`` and
# ``item`` are the Trafilatura spellings of a table cell and a list item; the
# parser also accepts the standard ``td``/``th`` and ``li`` spellings so the
# fixture seam and the real extractor feed one parser.
_BLOCK = {
    "h1": ("heading", 1),
    "h2": ("heading", 2),
    "h3": ("heading", 3),
    "h4": ("heading", 4),
    "h5": ("heading", 5),
    "h6": ("heading", 6),
    "p": ("paragraph", None),
    "li": ("list_item", None),
    "item": ("list_item", None),
    "blockquote": ("quote", None),
    "pre": ("code", None),
    "td": ("table_cell", None),
    "th": ("table_cell", None),
    "cell": ("table_cell", None),
}

# Trafilatura spells a heading ``<head rend="h1">``; the level comes from the
# ``rend`` attribute, not the tag name.
_HEADING_REND = {"h1": 1, "h2": 2, "h3": 3, "h4": 4, "h5": 5, "h6": 6}

_SKIP = frozenset(
    {
        "script",
        "style",
        "nav",
        "header",
        "footer",
        "aside",
        "form",
        "noscript",
        "iframe",
        "template",
        "svg",
        "button",
        "select",
        "dialog",
    }
)

_CONTAINER = frozenset(
    {
        "body",
        "html",
        "article",
        "main",
        "section",
        "div",
        "ul",
        "ol",
        "list",
        "table",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "row",
        "figure",
        "figcaption",
        "span",
        "em",
        "strong",
        "b",
        "i",
        "u",
        "code",
        "br",
    }
)

_WHITESPACE = re.compile(r"\s+")


def _normalize(text: str) -> str:
    return _WHITESPACE.sub(" ", text).strip()


@dataclass
class _Frame:
    tag: str
    path: str
    kind: str | None = None
    level: int | None = None
    ordered: bool | None = None
    index: int | None = None
    row: int | None = None
    column: int | None = None
    parts: list[str] = field(default_factory=list)
    links: list[WebLink] = field(default_factory=list)
    open_href: str | None = None
    open_anchor: list[str] = field(default_factory=list)


class _BlockParser(HTMLParser):
    """Emit ordered :class:`WebUnit` values from a cleaned DOM subtree."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._frames: list[_Frame] = []
        self._units: list[WebUnit] = []
        self._skip = 0
        self._counters: dict[tuple[int, str], int] = {}
        self._row = -1
        self._col = 0

    # -- path/counter helpers -------------------------------------------------
    def _index(self, tag: str) -> int:
        parent_path = self._frames[-1].path if self._frames else ""
        key = (parent_path, tag)
        value = self._counters.get(key, 0)
        self._counters[key] = value + 1
        return value

    def _path(self, tag: str, index: int) -> str:
        prefix = self._frames[-1].path if self._frames else ""
        return f"{prefix}/{tag}[{index}]" if prefix else f"{tag}[{index}]"

    # -- text/links -----------------------------------------------------------
    def _text_frame(self) -> _Frame | None:
        for frame in reversed(self._frames):
            if frame.kind is not None:
                return frame
        return None

    def handle_data(self, data: str) -> None:
        if self._skip or not data:
            return
        frame = self._text_frame()
        if frame is None:
            return
        frame.parts.append(data)
        if frame.open_href is not None:
            frame.open_anchor.append(data)

    # -- start tags -----------------------------------------------------------
    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if self._skip or tag in _SKIP:
            self._skip += 1
            return
        attributes = dict(attrs)
        if tag in ("img", "graphic"):
            self._emit_image(attributes)
            return
        if tag == "a":
            frame = self._text_frame()
            if frame is not None:
                frame.open_href = attributes.get("href")
                frame.open_anchor = []
            return
        if tag in ("td", "th", "cell"):
            self._col += 1
        if tag in ("tr", "row"):
            self._row += 1
            self._col = 0
        if tag == "head" and attributes.get("rend") in _HEADING_REND:
            kind, level = "heading", _HEADING_REND[attributes["rend"]]
        elif tag in _BLOCK:
            kind, level = _BLOCK[tag]
        elif tag in _CONTAINER:
            kind, level = None, None
        else:
            return
        is_list_item = tag in ("li", "item")
        is_list = tag in ("ul", "ol", "list")
        if is_list_item:
            ordered = self._in_ordered_list()
        elif is_list:
            ordered = tag == "ol" or (tag == "list" and attributes.get("rend") == "ol")
        else:
            ordered = None
        index = self._index(tag)
        frame = _Frame(
            tag=tag,
            path=self._path(tag, index),
            kind=kind,
            level=level,
            ordered=ordered,
            index=index,
            row=self._row if tag in ("td", "th", "cell") else None,
            column=self._col - 1 if tag in ("td", "th", "cell") else None,
        )
        self._frames.append(frame)

    def _in_ordered_list(self) -> bool:
        for frame in reversed(self._frames):
            if frame.tag in ("ul", "ol", "list"):
                return bool(frame.ordered)
        return False

    # -- end tags -------------------------------------------------------------
    def handle_endtag(self, tag: str) -> None:
        if self._skip:
            self._skip -= 1
            return
        if tag == "a":
            frame = self._text_frame()
            if frame is not None and frame.open_href is not None:
                anchor = _normalize("".join(frame.open_anchor))
                if anchor:
                    frame.links.append(WebLink(href=frame.open_href, text=anchor))
                frame.open_href = None
                frame.open_anchor = []
            return
        if tag not in _BLOCK and tag not in _CONTAINER and tag != "head":
            return
        if not self._frames or self._frames[-1].tag != tag:
            return
        frame = self._frames.pop()
        if frame.kind is None:
            return
        self._emit_block(frame)

    # -- emitters -------------------------------------------------------------
    def _emit_image(self, attributes: dict) -> None:
        src = attributes.get("src") or attributes.get("data-src") or ""
        unit = WebUnit(
            ordinal=len(self._units),
            kind="image",
            text=_normalize(attributes.get("alt") or ""),
            dom_path=self._frames[-1].path if self._frames else "body",
            image_src=src,
            image_alt=attributes.get("alt"),
            image_title=attributes.get("title"),
        )
        self._units.append(unit)

    def _emit_block(self, frame: _Frame) -> None:
        text = _normalize("".join(frame.parts))
        if not text and frame.kind != "image":
            return
        unit = WebUnit(
            ordinal=len(self._units),
            kind=frame.kind or "paragraph",
            text=text,
            dom_path=frame.path,
            level=frame.level,
            list_ordered=frame.ordered,
            list_index=frame.index,
            row=frame.row,
            column=frame.column,
            links=tuple(frame.links),
        )
        self._units.append(unit)


def parse_blocks(html: str) -> tuple[WebUnit, ...]:
    """Parse an HTML string into ordered structural units with provenance."""

    if not isinstance(html, str) or not html.strip():
        return ()
    parser = _BlockParser()
    parser.feed(html)
    parser.close()
    return tuple(parser._units)


def _first_title(html: str) -> str:
    match = re.search(r"<title[^>]*>(.*?)</title>", html, re.IGNORECASE | re.DOTALL)
    if match is None:
        return ""
    return _normalize(match.group(1))


def _absolute(src: str, base: str) -> str:
    if not src:
        return ""
    try:
        return urllib.parse.urljoin(base, src)
    except ValueError:
        return src


def _resolved(html: str, base: str) -> tuple[WebUnit, ...]:
    units = parse_blocks(html)
    return tuple(
        WebUnit(
            ordinal=unit.ordinal,
            kind=unit.kind,
            text=unit.text,
            dom_path=unit.dom_path,
            level=unit.level,
            list_ordered=unit.list_ordered,
            list_index=unit.list_index,
            row=unit.row,
            column=unit.column,
            image_src=_absolute(unit.image_src or "", base) or None,
            image_alt=unit.image_alt,
            image_title=unit.image_title,
            links=unit.links,
        )
        for unit in units
    )


def extract_body(html: str, url: str) -> tuple[str, dict[str, str | None]]:
    """Extract the main body and metadata with Trafilatura.

    Returns ``(body_html, metadata)`` where ``metadata`` carries title, author,
    sitename, date, language and description. ``body_html`` is the serialized
    body element: Trafilatura returns its ``body`` as an ``lxml`` element in the
    XML/TEI shape (``<head rend>``/``<row>``/``<cell>``/``<list>``/``<item>``/
    ``<graphic>``), so it is stringified here before ``parse_blocks`` maps those
    tags back to headings, table cells, list items and images. Trafilatura is
    imported lazily; a missing dependency raises :class:`DependencyError`. The
    caller keeps the canonical ``url`` so relative image sources can be resolved
    afterwards.
    """

    try:
        import trafilatura  # type: ignore[import-not-found]
    except ImportError as error:
        raise DependencyError("trafilatura is not installed") from error
    try:
        document = trafilatura.bare_extraction(
            html,
            url=url,
            with_metadata=True,
            include_images=True,
            include_links=True,
            favor_precision=False,
        )
    except Exception as error:  # noqa: BLE001 - any trafilatura failure is one outcome
        raise ExtractionError(f"trafilatura failed: {error}") from error
    if document is None:
        raise ExtractionError("trafilatura returned no document")
    body_element = getattr(document, "body", None)
    if body_element is None:
        raise ExtractionError("trafilatura returned no body")
    if isinstance(body_element, str):
        body = body_element
    else:
        try:
            from lxml import etree  # type: ignore[import-not-found]
        except ImportError as error:
            raise DependencyError("lxml is not installed") from error
        body = etree.tostring(body_element, encoding="unicode")
    metadata: dict[str, str | None] = {
        "title": getattr(document, "title", "") or "",
        "author": getattr(document, "author", None),
        "site_name": getattr(document, "sitename", None),
        "published_at": getattr(document, "date", None),
        "language": getattr(document, "language", None),
        "description": getattr(document, "description", None),
    }
    return body, metadata


def struct_to_document(
    html: str,
    *,
    url: str,
    title: str = "",
    language: str = "und",
    rendered: bool = False,
    author: str | None = None,
    site_name: str | None = None,
    description: str | None = None,
    published_at: str | None = None,
) -> WebDocument:
    """Build a :class:`WebDocument` from already-extracted body HTML."""

    units = _resolved(html, url)
    if not units:
        raise ExtractionError("no body structure was extracted")
    return WebDocument(
        url=url,
        title=title or _first_title(html),
        language=language,
        units=units,
        rendered=rendered,
        author=author,
        site_name=site_name,
        description=description,
        published_at=published_at,
    )
