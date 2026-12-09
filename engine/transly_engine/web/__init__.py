"""Web capability: public-URL validation, static/SPA body extraction and images.

The package validates a pasted link is a well-formed public http(s) URL with
public DNS and redirect targets, extracts the ordered body structure (headings,
paragraphs, list items, quotes, code, table cells and images) with DOM
provenance through Trafilatura, and renders JavaScript pages in a fresh
isolated browser context that never attaches a user profile. Body images are
downloaded with a ``Referer`` header; a failed image records an ``ASSET_MISSING``
warning without undoing the body.

Trafilatura is imported lazily and the SPA renderer launches the installed
Chrome/Edge through the DevTools Protocol, mirroring the OCR/image/asr
capabilities: importing this package never loads a network or browser runtime,
and a missing extraction dependency surfaces as :class:`DependencyError` at
first use while a missing browser surfaces as :class:`BrowserNotFoundError`.
"""

from __future__ import annotations

from .errors import (
    BrowserNotFoundError,
    DependencyError,
    ExtractionError,
    ImageFetchError,
    LoginWallError,
    PrivateTargetError,
    UrlValidationError,
    WebError,
)
from .types import WebDocument, WebLink, WebUnit

__all__ = [
    "BrowserNotFoundError",
    "DependencyError",
    "ExtractionError",
    "ImageFetchError",
    "LoginWallError",
    "PrivateTargetError",
    "UrlValidationError",
    "WebDocument",
    "WebError",
    "WebLink",
    "WebUnit",
]
