"""Classified web-capability failures.

Each error names one deterministic outcome so the Rust host and the driver can
tell a missing browser from a private target from a login wall from a broken
image. The registration maps these to classified pauses instead of fabricated
successes; the driver asserts the mapping. No message carries a secret, a cookie
or a full signed URL.
"""

from __future__ import annotations

from enum import Enum

__all__ = [
    "BrowserNotFoundError",
    "DependencyError",
    "ExtractionError",
    "ImageFetchError",
    "LoginWallError",
    "PrivateTargetError",
    "UrlValidationError",
    "WebError",
    "WebLinkError",
]


class WebLinkError(str, Enum):
    """The closed ``WEB_*`` domain-code set for the web link pipeline.

    Mirrors ``crates/core/src/enums.rs``. A URL rejection is deterministic: the
    user must paste a different link, so the code never drives an automatic
    retry.
    """

    URL_INVALID = "WEB_URL_INVALID"
    QUERY_NOT_DURABLE = "WEB_QUERY_NOT_DURABLE"
    FRAGMENT_NOT_DURABLE = "WEB_FRAGMENT_NOT_DURABLE"
    HOST_UNRESOLVED = "WEB_HOST_UNRESOLVED"
    PRIVATE_TARGET = "WEB_PRIVATE_TARGET"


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
    ``code`` names the exact rule so the UI can explain what to change; it
    defaults to the coarse ``WEB_URL_INVALID``.
    """

    def __init__(
        self,
        message: str,
        code: WebLinkError = WebLinkError.URL_INVALID,
    ) -> None:
        super().__init__(message)
        self.code = code


class PrivateTargetError(WebError):
    """The URL, a DNS answer or a redirect target is not on the public internet.

    Loopback, link-local, site-local and other reserved address ranges are
    refused so a pasted URL cannot probe the local machine.
    """

    def __init__(
        self,
        message: str,
        code: WebLinkError = WebLinkError.PRIVATE_TARGET,
    ) -> None:
        super().__init__(message)
        self.code = code


class LoginWallError(WebError):
    """The page requires authentication or payment and is not extractable."""


class BrowserNotFoundError(WebError):
    """No supported system browser is available for isolated SPA rendering."""


class ExtractionError(WebError):
    """Static and rendered extraction both produced no usable body."""


class ImageFetchError(WebError):
    """A body image could not be downloaded (hotlink protection, expired URL)."""
