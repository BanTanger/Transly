"""Classified web-capability failures.

Each error names one deterministic outcome so the Rust host and the driver can
tell a missing browser from a private target from a login wall from a broken
image. The registration maps these to classified pauses instead of fabricated
successes; the driver asserts the mapping. No message carries a secret, a cookie
or a full signed URL.
"""

from __future__ import annotations

__all__ = [
    "BrowserNotFoundError",
    "DependencyError",
    "ExtractionError",
    "ImageFetchError",
    "LoginWallError",
    "PrivateTargetError",
    "UrlValidationError",
    "WebError",
]


class WebError(RuntimeError):
    """Base class for classified web-capability failures."""


class DependencyError(WebError):
    """A required extraction or rendering runtime is not installed.

    Trafilatura and Playwright are imported lazily; a product engine without
    them raises this instead of a bare ``ImportError``.
    """


class UrlValidationError(WebError):
    """The URL is not a well-formed public http(s) link.

    Covers a missing scheme, userinfo, a fragment, or a non-canonical form.
    """


class PrivateTargetError(WebError):
    """The URL, a DNS answer or a redirect target is not on the public internet.

    Loopback, link-local, site-local and other reserved address ranges are
    refused so a pasted URL cannot probe the local machine.
    """


class LoginWallError(WebError):
    """The page requires authentication or payment and is not extractable."""


class BrowserNotFoundError(WebError):
    """No supported system browser is available for isolated SPA rendering."""


class ExtractionError(WebError):
    """Static and rendered extraction both produced no usable body."""


class ImageFetchError(WebError):
    """A body image could not be downloaded (hotlink protection, expired URL)."""
