"""Ordered structure extraction: kinds, positions, provenance and boilerplate."""

from __future__ import annotations

from transly_engine.web.extract import parse_blocks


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
