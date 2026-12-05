"""Ordered structure extraction: kinds, positions, provenance and boilerplate."""

from __future__ import annotations

from transly_engine.web.extract import extract_body, parse_blocks, struct_to_document
from transly_engine.web.types import redact_query, WebLink, WebUnit


HTML = """\
<html><body>
<nav><a href="/">Home</a></nav>
<article>
  <h1>Title</h1>
  <p>Opening paragraph.</p>
  <h2>Sub</h2>
  <blockquote>A quoted passage.</blockquote>
  <pre>print(1)</pre>
  <img src="/i.png" alt="an image">
  <ol><li>first</li><li>second</li></ol>
</article>
</body></html>
"""


def test_ordered_kinds_and_positions():
    units = parse_blocks(HTML)
    kinds = [unit.kind for unit in units]
    assert kinds == [
        "heading",
        "paragraph",
        "heading",
        "quote",
        "code",
        "image",
        "list_item",
        "list_item",
    ]
    assert [unit.ordinal for unit in units] == list(range(len(units)))


def test_navigation_is_skipped():
    units = parse_blocks(HTML)
    assert all("nav" not in unit.dom_path for unit in units)
    assert all("Home" not in unit.text for unit in units)


def test_dom_provenance_is_stable_and_unique():
    units = parse_blocks(HTML)
    paths = [unit.dom_path for unit in units]
    assert len(set(paths)) == len(paths)
    assert units[0].dom_path.endswith("/h1[0]")
    assert units[5].kind == "image"
    assert units[5].image_src == "/i.png"
    assert units[5].image_alt == "an image"


def test_heading_levels_and_list_ordering():
    units = parse_blocks(HTML)
    headings = [unit for unit in units if unit.kind == "heading"]
    assert [unit.level for unit in headings] == [1, 2]
    lists = [unit for unit in units if unit.kind == "list_item"]
    assert [unit.list_ordered for unit in lists] == [True, True]
    assert [unit.list_index for unit in lists] == [0, 1]


def test_empty_html_yields_no_units():
    assert parse_blocks("") == ()
    assert parse_blocks("<html><body></body></html>") == ()


REAL_HTML = """\
<html><head><title>Real Article</title></head><body><article>
<h1>Real Heading One</h1>
<p>This is a real paragraph with enough words that the extractor keeps it.</p>
<h2>Second section</h2>
<p>Another paragraph that survives boilerplate removal.</p>
<table><tr><th>Term</th><th>Meaning</th></tr><tr><td>alpha</td><td>beta</td></tr></table>
<ul><li>first item</li><li>second item</li></ul>
<img src="/images/cover.png" alt="the cover image">
</article></body></html>
"""


def test_real_extract_body_preserves_headings_tables_lists_images():
    # The real Trafilatura extractor returns an lxml body in its own tag shape
    # (<head rend>, <row>/<cell>, <list>/<item>, <graphic>); extract_body must
    # serialize it and struct_to_document must map every one of those tags back
    # to the ordered structural units.
    body, metadata = extract_body(REAL_HTML, "https://article.test/real")
    assert isinstance(body, str)
    assert metadata["title"] == "Real Heading One"
    document = struct_to_document(
        body, url="https://article.test/real", title=metadata["title"] or ""
    )
    kinds = [unit.kind for unit in document.units]
    assert "heading" in kinds and "paragraph" in kinds
    assert kinds.count("table_cell") == 4
    assert kinds.count("list_item") == 2
    assert kinds.count("image") == 1
    headings = [unit for unit in document.units if unit.kind == "heading"]
    assert [unit.level for unit in headings] == [1, 2]
    cells = [unit for unit in document.units if unit.kind == "table_cell"]
    assert [(unit.row, unit.column) for unit in cells] == [
        (0, 0), (0, 1), (1, 0), (1, 1),
    ]
    image = next(unit for unit in document.units if unit.kind == "image")
    assert image.image_src == "https://article.test/images/cover.png"
    assert image.image_alt == "the cover image"


def test_query_bearing_image_url_is_redacted_when_serialized():
    unit = WebUnit(
        ordinal=0,
        kind="image",
        text="",
        dom_path="body/article/img[0]",
        image_src="https://cdn.test/i.png?x-expires=123&x-signature=abc",
    )
    assert unit.as_dict()["image_src"] == "https://cdn.test/i.png"
    assert redact_query("https://cdn.test/i.png#frag") == "https://cdn.test/i.png"
    assert redact_query("") == ""


def test_query_bearing_link_href_is_redacted_when_serialized():
    # design 15 §2.4 keeps a retained body link's target but never its query
    # parameters: a query can carry a per-session token.
    unit = WebUnit(
        ordinal=0,
        kind="paragraph",
        text="A paragraph with a link.",
        dom_path="body/article/p[0]",
        links=(
            WebLink(href="https://site.test/article?session=secret", text="read more"),
            WebLink(href="https://site.test/plain", text="plain"),
        ),
    )
    assert unit.as_dict()["links"] == [
        {"href": "https://site.test/article", "text": "read more"},
        {"href": "https://site.test/plain", "text": "plain"},
    ]
