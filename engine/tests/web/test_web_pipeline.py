"""End-to-end web orchestration over the synthetic fixture seams.

Every case runs the real ``run_resolve_link`` / ``run_extract_web`` /
``run_fetch_images`` functions with the synthetic resolver, fetcher, renderer and
extractor built from the fixture directory; nothing here calls the extractor's
private parser directly, so the classification and ordering paths are the ones
the product dispatcher drives.
"""

from __future__ import annotations

from pathlib import Path

import pytest

from transly_engine.web.errors import (
    BrowserNotFoundError,
    LoginWallError,
    PrivateTargetError,
)
from transly_engine.web.pipeline import (
    FetchedPage,
    build_fixture_seams,
    run_extract_web,
    run_resolve_link,
)

FIXTURES = Path(__file__).parent / "fixtures"


def seams(fixture: str) -> dict:
    return build_fixture_seams(FIXTURES, fixture)


def test_static_extraction_orders_body_and_images():
    s = seams("static")
    document = run_extract_web(
        "https://article.test/static",
        fetch_html=s["fetch_html"],
        extract=s["extract"],
        render=s["render"],
    )
    kinds = [unit.kind for unit in document.units]
    assert "heading" in kinds and "paragraph" in kinds and "image" in kinds
    images = [unit for unit in document.units if unit.kind == "image"]
    assert len(images) == 1
    # The image sits between the second and third paragraphs, not at the end.
    index = document.units.index(images[0])
    assert document.units[index - 1].kind == "paragraph"
    assert document.units[index + 1].kind == "heading"
    # Boilerplate (nav/footer) must not leak into the body.
    assert all("Home" not in unit.text for unit in document.units)
    assert all("footer" not in unit.text for unit in document.units)


def test_spa_renders_instead_of_injecting_the_result():
    # The SPA shell has an empty root, so static extraction finds nothing and the
    # renderer must run; the rendered DOM is a different document.
    shell = (FIXTURES / "spa.html").read_text(encoding="utf-8")
    assert "only exists after JavaScript" not in shell
    s = seams("spa")
    document = run_extract_web(
        "https://article.test/spa",
        fetch_html=s["fetch_html"],
        extract=s["extract"],
        render=s["render"],
    )
    assert document.rendered is True
    texts = " ".join(unit.text for unit in document.units)
    assert "only exists after JavaScript" in texts


def test_loading_shell_triggers_render():
    # A "Loading…" shell is not a usable article: its visible text is far below
    # the extraction threshold, so the renderer must run instead of returning
    # the placeholder as the body.
    shell = (FIXTURES / "loading.html").read_text(encoding="utf-8")
    assert "only appears after" not in shell
    s = seams("loading")
    document = run_extract_web(
        "https://article.test/loading",
        fetch_html=s["fetch_html"],
        extract=s["extract"],
        render=s["render"],
    )
    assert document.rendered is True
    texts = " ".join(unit.text for unit in document.units)
    assert "only appears after" in texts


def test_table_list_and_images_keep_order_and_position():
    s = seams("images")
    document = run_extract_web(
        "https://article.test/images",
        fetch_html=s["fetch_html"],
        extract=s["extract"],
        render=s["render"],
    )
    cells = [unit for unit in document.units if unit.kind == "table_cell"]
    assert [(unit.row, unit.column) for unit in cells] == [
        (0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1),
    ]
    lists = [unit for unit in document.units if unit.kind == "list_item"]
    assert [unit.list_ordered for unit in lists] == [False, False, True, True]
    images = [unit for unit in document.units if unit.kind == "image"]
    assert len(images) == 2
    # Ordinals are dense and reflect document order.
    assert [unit.ordinal for unit in document.units] == list(range(len(document.units)))


def test_login_wall_is_classified():
    s = seams("login")
    with pytest.raises(LoginWallError):
        run_extract_web(
            "https://article.test/login",
            fetch_html=s["fetch_html"],
            extract=s["extract"],
            render=s["render"],
        )


def test_missing_browser_is_classified():
    # `nobrowser` is an SPA shell with no rendered fixture, so the renderer
    # reports that no supported browser produced the DOM.
    s = seams("nobrowser")
    with pytest.raises(BrowserNotFoundError):
        run_extract_web(
            "https://article.test/nobrowser",
            fetch_html=s["fetch_html"],
            extract=s["extract"],
            render=s["render"],
        )


def test_private_dns_is_classified():
    s = seams("private")
    with pytest.raises(PrivateTargetError):
        run_resolve_link(
            "https://private.test/article",
            resolver=s["resolver"],
            fetcher=s["fetcher"],
        )


def test_private_redirect_is_classified():
    s = seams("redirect")
    with pytest.raises(PrivateTargetError):
        run_resolve_link(
            "https://redirect.test/start",
            resolver=s["resolver"],
            fetcher=s["fetcher"],
        )


def test_clean_url_resolves():
    s = seams("static")
    canonical = run_resolve_link(
        "https://article.test/static", resolver=s["resolver"], fetcher=s["fetcher"]
    )
    assert canonical.url == "https://article.test/static"


def test_extraction_uses_the_canonical_url_after_a_public_redirect():
    # The real fetcher follows validated redirects; extraction, rendering and
    # relative image resolution must use the final URL, not the http first hop.
    s = seams("static")

    def redirected(url: str) -> FetchedPage:
        page = s["fetch_html"](url)
        return FetchedPage(url="https://www.article.test/static", html=page.html)

    document = run_extract_web(
        "http://article.test/static",
        fetch_html=redirected,
        extract=s["extract"],
        render=s["render"],
    )
    assert document.url == "https://www.article.test/static"
    image = next(unit for unit in document.units if unit.kind == "image")
    assert image.image_src == "https://www.article.test/images/cover.png"


def test_real_fetch_reports_the_canonical_url(monkeypatch):
    from transly_engine.web import urls
    from transly_engine.web.pipeline import _real_fetch_html

    def fake_fetch_public(url: str):
        assert url == "http://article.test/start"
        return (
            b"<html><body><p>body</p></body></html>",
            urls.CanonicalUrl(
                url="https://www.article.test/start",
                scheme="https",
                host="www.article.test",
                port=None,
                path="/start",
            ),
            200,
            {},
        )

    monkeypatch.setattr(urls, "fetch_public", fake_fetch_public)
    page = _real_fetch_html("http://article.test/start")
    assert page.url == "https://www.article.test/start"
    assert "body" in page.html
