"""Body-image download.

The extractor names the images that belong to the body (each an :class:`WebUnit`
of kind ``image``); this module downloads their bytes so the image pipeline can
commit them as Assets. The request carries the page origin as ``Referer``, which
satisfies common hotlink protection. A failed download is a classified
:class:`ImageFetchError`, never a silent empty image: the body keeps its text
and the Job records an ``ASSET_MISSING`` warning.

Signed or query-bearing image URLs may be fetched but are never persisted: the
caller stores only the committed Asset path, not the raw URL.
"""

from __future__ import annotations

import urllib.error
import urllib.request
from dataclasses import dataclass

from .errors import ImageFetchError

__all__ = ["DownloadedImage", "download_image", "fetch_body_images"]

_REFERER = "Referer"


@dataclass(frozen=True, slots=True)
class DownloadedImage:
    src: str
    bytes: bytes
    content_type: str | None = None


def download_image(
    src: str,
    *,
    referer: str | None = None,
    timeout: float = 15.0,
) -> DownloadedImage:
    """Download one image and return its bytes.

    A non-http(s) source, an empty source or any transport failure raises
    :class:`ImageFetchError`. The ``Referer`` header is set from ``referer`` when
    one is given.
    """

    if not src or not (src.startswith("http://") or src.startswith("https://")):
        raise ImageFetchError("image source is not a public http(s) URL")
    request = urllib.request.Request(src, method="GET")
    request.add_header("User-Agent", "transly-web/1.0")
    if referer:
        request.add_header(_REFERER, referer)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = response.read()
            content_type = response.headers.get("Content-Type")
    except (urllib.error.URLError, OSError, ValueError) as error:
        raise ImageFetchError(f"image download failed: {error}") from error
    return DownloadedImage(src=src, bytes=payload, content_type=content_type)


def fetch_body_images(
    sources: list[str],
    *,
    referer: str | None = None,
) -> tuple[list[DownloadedImage], list[str]]:
    """Download every body image source.

    Returns ``(downloaded, failed_sources)``; a failed source never aborts the
    rest, so one broken image cannot undo the page body.
    """

    downloaded: list[DownloadedImage] = []
    failed: list[str] = []
    for source in sources:
        try:
            downloaded.append(download_image(source, referer=referer))
        except ImageFetchError:
            failed.append(source)
    return downloaded, failed
