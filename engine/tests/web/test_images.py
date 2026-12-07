"""Body-image download: referer, failure classification and the missing-image path."""

from __future__ import annotations

import pytest

from transly_engine.web.errors import ImageFetchError
from transly_engine.web.images import download_image, fetch_body_images


def test_download_requires_public_scheme():
    for source in ("", "ftp://host/i.png", "data:image/png;base64,AA=="):
        with pytest.raises(ImageFetchError):
            download_image(source)


def test_failed_download_is_classified_and_body_survives():
    # A host that cannot resolve fails deterministically without the network.
    downloaded, failed = fetch_body_images(
        ["http://invalid.invalid/nope.png"], referer="https://article.test/"
    )
    assert downloaded == []
    assert failed == ["http://invalid.invalid/nope.png"]


def test_downloader_passes_referer_header(monkeypatch):
    captured = {}

    def fake_open(request, timeout):
        captured["referer"] = request.get_header("Referer")

        class Response:
            headers = {"Content-Type": "image/png"}

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

            def read(self):
                return b"png-bytes"

        return Response()

    monkeypatch.setattr("urllib.request.urlopen", fake_open)
    result = download_image("https://cdn.test/i.png", referer="https://article.test/")
    assert captured["referer"] == "https://article.test/"
    assert result.bytes == b"png-bytes"
    assert result.content_type == "image/png"
