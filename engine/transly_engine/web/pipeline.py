"""Web-capability orchestration: resolve, extract, fetch images.

The three stage functions are pure over their seams so the unit suite can prove
every classification without the network or a browser, while the product path
wires the real DNS, HTTP, Trafilatura and Playwright backends. The fixture seam
is built by :func:`build_fixture_seams` and only the registration wires it when
the engine was launched with ``--test-fixtures``.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from .errors import (
    BrowserNotFoundError,
    ExtractionError,
    ImageFetchError,
    LoginWallError,
)
from .extract import (
    MIN_OUTPUT_SIZE,
    extract_body,
    struct_to_document,
)
from .fixtures import PUBLIC_FIXTURE_IP, test_fixtures_dir
from .images import DownloadedImage, fetch_body_images
from .render import render_spa
from .types import WebDocument
from .urls import CanonicalUrl, check_redirects

__all__ = [
    "FetchedPage",
    "build_fixture_seams",
    "detect_login_wall",
    "run_extract_web",
    "run_fetch_images",
    "run_resolve_link",
]

HtmlFetcher = Callable[[str], "FetchedPage"]
Extractor = Callable[[str, str, bool], WebDocument]
Renderer = Callable[[str], str]


@dataclass(frozen=True, slots=True)
class FetchedPage:
    """One fetched page: the canonical URL after validated redirects, and its HTML."""

    url: str
    html: str


# A page is a login wall when it exposes a password field and carries no
# meaningful article body: the login form is the whole page.
_LOGIN_MARKERS = (
    '<input type="password"',
    '<input type=\'password\'',
    'name="password"',
    "name='password'",
)


def detect_login_wall(html: str) -> bool:
    """Heuristic: a page with a password field and no real body is a login wall."""

    lowered = html.lower()
    if not any(marker in lowered for marker in _LOGIN_MARKERS):
        return False
    body = _body_text_length(lowered)
    return body < MIN_OUTPUT_SIZE


def _body_text_length(html: str) -> int:
    import re

    stripped = re.sub(r"<[^>]+>", " ", html)
    return len(re.sub(r"\s+", "", stripped))


def _real_fetch_html(url: str) -> FetchedPage:
    """Fetch the page, following only validated public redirects.

    A pasted public link commonly redirects http to https or to the ``www``
    host. `fetch_public` re-validates and pins every hop, so the body arrives
    from the canonical URL instead of the first hop's 301 being classified as a
    failed page.
    """

    from .urls import fetch_public

    body, canonical, status, _headers = fetch_public(url)
    if not 200 <= status < 300:
        raise ExtractionError(f"page fetch returned HTTP {status}")
    return FetchedPage(url=canonical.url, html=body.decode("utf-8", errors="replace"))


def _real_extract(html: str, url: str, rendered: bool) -> WebDocument:
    body, metadata = extract_body(html, url)
    if not body.strip():
        raise ExtractionError("no body was extracted")
    document = struct_to_document(
        body,
        url=url,
        title=metadata["title"],
        language=metadata["language"] or "und",
        rendered=rendered,
        author=metadata["author"],
        site_name=metadata["site_name"],
        description=metadata["description"],
        published_at=metadata["published_at"],
    )
    return document


def run_resolve_link(
    url: str,
    *,
    resolver=None,
    fetcher=None,
) -> CanonicalUrl:
    """Validate the URL and every redirect hop, returning the canonical URL."""

    return check_redirects(url, resolver=resolver, fetcher=fetcher)


def run_extract_web(
    url: str,
    *,
    fetch_html: HtmlFetcher | None = None,
    extract: Extractor | None = None,
    render: Renderer | None = None,
) -> WebDocument:
    """Fetch, extract, render on the SPA signal, and return the ordered body.

    The page is fetched once and statically extracted. Public redirects are
    followed inside the real fetcher, so every later step (extraction, rendering
    and relative image resolution) uses the canonical page URL the body came
    from. An empty or near-empty body is the SPA signal: the page is rendered in
    a fresh isolated context and re-extracted. A login wall is refused before
    any rendering, and a missing browser surfaces as
    :class:`BrowserNotFoundError` from the renderer.
    """

    fetch_html = fetch_html or _real_fetch_html
    extract = extract or _real_extract
    render = render or render_spa
    page = fetch_html(url)
    html = page.html
    if detect_login_wall(html):
        raise LoginWallError("page requires authentication")
    try:
        document = extract(html, page.url, False)
    except ExtractionError:
        document = None
    if document is not None and _is_substantial(document):
        return document
    rendered_html = render(page.url)
    if detect_login_wall(rendered_html):
        raise LoginWallError("rendered page requires authentication")
    return extract(rendered_html, page.url, True)


def _is_substantial(document: WebDocument) -> bool:
    # A static body only suppresses rendering when it carries a real article: at
    # least MIN_OUTPUT_SIZE characters of visible text. A "Loading…" shell (or a
    # page of images alone) falls below that and is rendered instead of being
    # returned as a fake article.
    visible = "".join(unit.text for unit in document.units)
    return len(re.sub(r"\s+", "", visible)) >= MIN_OUTPUT_SIZE


def run_fetch_images(
    document: WebDocument,
    *,
    downloader=None,
    referer: str | None = None,
) -> tuple[list[DownloadedImage], list[str]]:
    """Download every body image, returning ``(downloaded, failed)``."""

    sources = [unit.image_src for unit in document.units if unit.kind == "image" and unit.image_src]
    if downloader is not None:
        downloaded: list[DownloadedImage] = []
        failed: list[str] = []
        for source in sources:
            try:
                downloaded.append(downloader(source, referer=referer))
            except ImageFetchError:
                failed.append(source)
        return downloaded, failed
    return fetch_body_images(sources, referer=referer)


def build_fixture_seams(fixture_dir: Path, fixture: str):
    """Build the synthetic resolver, fetcher, extractor, renderer and downloader.

    ``fixture`` names the file stem in ``fixture_dir`` (for example ``static``
    reads ``static.html``). The resolver maps fixture hosts to a public
    documentation address unless ``<fixture>.resolve.json`` overrides it, which
    is how the private-target probes are driven.
    """

    resolve_path = fixture_dir / f"{fixture}.resolve.json"
    addresses: dict[str, list[str]] = {}
    if resolve_path.is_file():
        addresses = json.loads(resolve_path.read_text(encoding="utf-8"))
    redirects: dict[str, list[str]] = {}
    redirect_path = fixture_dir / f"{fixture}.redirect.json"
    if redirect_path.is_file():
        redirects = json.loads(redirect_path.read_text(encoding="utf-8"))

    def resolver(host: str, port: int) -> list[str]:
        return addresses.get(host, [PUBLIC_FIXTURE_IP])

    def fetcher(url: str) -> tuple[str, str]:
        chain = redirects.get(url)
        if chain:
            return chain[0], "302"
        return url, "200"

    def fetch_html(url: str) -> FetchedPage:
        html = (fixture_dir / f"{fixture}.html").read_text(encoding="utf-8")
        return FetchedPage(url=url, html=html)

    def render(url: str) -> str:
        rendered = fixture_dir / f"{fixture}.rendered.html"
        if not rendered.is_file():
            raise BrowserNotFoundError(
                f"no fixture renderer for {fixture!r} (no supported browser)"
            )
        return rendered.read_text(encoding="utf-8")

    def extract(html: str, url: str, rendered: bool) -> WebDocument:
        return struct_to_document(html, url=url, rendered=rendered)

    def downloader(source: str, referer: str | None) -> DownloadedImage:
        import hashlib

        if "broken" in source:
            raise ImageFetchError(f"image download failed: {source}")
        digest = hashlib.sha256(source.encode("utf-8")).hexdigest()
        payload = f"fixture-image:{digest}".encode("utf-8")
        return DownloadedImage(src=source, bytes=payload, content_type="image/png")

    return {
        "resolver": resolver,
        "fetcher": fetcher,
        "fetch_html": fetch_html,
        "render": render,
        "extract": extract,
        "downloader": downloader,
    }
