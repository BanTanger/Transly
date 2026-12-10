"""Public-URL validation: scheme, credentials, query, fragment, private targets."""

from __future__ import annotations

import http.server
import threading
import urllib.request

import pytest

from transly_engine.web.errors import PrivateTargetError, UrlValidationError, WebLinkError
from transly_engine.web.urls import (
    _probe_pinned,
    check_redirects,
    fetch_pinned,
    fetch_public,
    is_public_ip,
    resolve_host,
    validate_public_url,
)


def test_public_ipv4_is_accepted():
    assert is_public_ip("8.8.8.8")
    assert is_public_ip("203.0.113.10") is False  # documentation range


def test_private_and_reserved_ranges_are_refused():
    for address in ("127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1",
                    "169.254.1.1", "::1", "fe80::1", "fc00::1", "0.0.0.0"):
        assert not is_public_ip(address), address


def resolver(host: str, port: int):
    return {"public.test": ["8.8.8.8"], "private.test": ["192.168.1.10"]}.get(
        host, []
    )


def test_clean_url_is_canonicalized():
    canonical = validate_public_url("https://public.test/article/1", resolver=resolver)
    assert canonical.url == "https://public.test/article/1"
    assert canonical.origin == "https://public.test"


def test_query_is_refused():
    # A query can change what the server returns, so the caller re-pastes a
    # clean URL instead of the engine silently fetching another page.
    with pytest.raises(UrlValidationError) as query:
        validate_public_url("https://public.test/article?utm=1", resolver=resolver)
    assert query.value.code is WebLinkError.QUERY_NOT_DURABLE


def test_fragment_is_dropped_not_refused():
    # A fragment is resolved by the browser, never sent to the server. A reader
    # link such as `…/reader/1.html#2` is the same page, and canonicalizing
    # without it keeps the durable identity while the fetch still works.
    canonical = validate_public_url("https://public.test/article#sec", resolver=resolver)
    assert canonical.url == "https://public.test/article"


def test_scheme_is_restricted():
    for url in ("ftp://public.test/a", "file:///etc/passwd", "javascript:alert(1)"):
        with pytest.raises(UrlValidationError) as error:
            validate_public_url(url, resolver=resolver)
        assert error.value.code is WebLinkError.URL_INVALID


def test_credentials_are_refused():
    with pytest.raises(UrlValidationError):
        validate_public_url("https://user:pass@public.test/a", resolver=resolver)


def test_private_target_is_refused():
    with pytest.raises(PrivateTargetError) as error:
        validate_public_url("http://private.test/a", resolver=resolver)
    assert error.value.code is WebLinkError.PRIVATE_TARGET


def test_fake_ip_proxy_answer_is_accepted():
    # A TUN proxy in fake-IP mode answers every name from 198.18.0.0/15 and
    # routes the connection itself; the name is not a local service.
    def fake_ip(host: str, port: int):
        return ["198.18.0.13"]

    canonical = validate_public_url("https://public.test/article/1", resolver=fake_ip)
    assert canonical.url == "https://public.test/article/1"


def test_literal_fake_ip_stays_reserved():
    with pytest.raises(PrivateTargetError):
        validate_public_url(
            "http://198.18.0.13/a",
            resolver=lambda host, port: ["198.18.0.13"],
        )


def test_trailing_dot_fake_ip_literal_stays_reserved():
    # urlsplit keeps the extra dots, and the literal test must still see an
    # address rather than a name the proxy could answer.
    with pytest.raises(PrivateTargetError):
        validate_public_url(
            "http://198.18.0.13../a",
            resolver=lambda host, port: ["198.18.0.13"],
        )


def test_fake_ip_mixed_with_private_is_refused():
    def mixed(host: str, port: int):
        return ["198.18.0.13", "192.168.1.10"]

    with pytest.raises(PrivateTargetError):
        validate_public_url("https://public.test/a", resolver=mixed)


def test_mixed_public_and_non_public_answers_are_accepted_and_pinned():
    # A real host commonly answers with one public address and one address the
    # gate cannot dial (a Teredo or poisoned AAAA). The link is reachable at the
    # public address, so it must pass and the fetch must dial only that address.
    def mixed(host: str, port: int):
        return ["190.115.31.243", "2001::68f4:2bb6"]

    fetched: list[tuple[str, tuple[str, ...]]] = []

    def fetch(url: str, addresses: list[str]):
        fetched.append((url, tuple(addresses)))
        return b"<html>video</html>", 200, {"Content-Type": "text/html"}

    body, canonical, status, _headers = fetch_public(
        "https://video.test/watch/1", resolver=mixed, fetch=fetch
    )
    assert body == b"<html>video</html>"
    assert status == 200
    assert canonical.url == "https://video.test/watch/1"
    assert fetched == [("https://video.test/watch/1", ("190.115.31.243",))]


def test_check_redirects_probes_only_the_approved_addresses(monkeypatch):
    # The probe must dial the public answer, never the non-public one the gate
    # dropped, so a public host cannot smuggle a request to a local service.
    def mixed(host: str, port: int):
        return ["190.115.31.243", "2001::68f4:2bb6"]

    probed: list[tuple[str, tuple[str, ...]]] = []

    def fake_fetch(url, addresses, *, method, timeout):
        probed.append((url, tuple(addresses)))
        return b"", 200, {}

    monkeypatch.setattr("transly_engine.web.urls.fetch_pinned", fake_fetch)
    canonical = check_redirects("https://video.test/watch/1", resolver=mixed)
    assert canonical.url == "https://video.test/watch/1"
    assert probed == [("https://video.test/watch/1", ("190.115.31.243",))]


def test_unresolvable_host_is_refused():
    with pytest.raises(UrlValidationError) as error:
        validate_public_url("https://nope.test/a", resolver=resolver)
    assert error.value.code is WebLinkError.HOST_UNRESOLVED


def test_redirect_chain_to_private_is_refused():
    chain = {
        "https://public.test/start": "http://private.test/landing",
        "http://private.test/landing": "http://private.test/landing",
    }

    def fetcher(url: str):
        target = chain.get(url)
        return (target, "302") if target and target != url else (url, "200")

    with pytest.raises(PrivateTargetError):
        check_redirects("https://public.test/start", resolver=resolver, fetcher=fetcher)


def test_redirect_chain_stays_public():
    def fetcher(url: str):
        return (url, "200")

    canonical = check_redirects("https://public.test/start", resolver=resolver, fetcher=fetcher)
    assert canonical.url == "https://public.test/start"


def test_real_resolver_resolves_localhost_to_private():
    # The real resolver must classify the loopback as private, exercising the
    # production path without the injected seam.
    addresses = resolve_host("localhost", 443)
    assert addresses
    assert all(not is_public_ip(address) for address in addresses)


REDIRECT_ADDRESSES = {
    "public.test": ["8.8.8.8"],
    "www.public.test": ["1.1.1.1"],
    "private.test": ["10.0.0.5"],
}


def redirect_resolver(host: str, port: int):
    return REDIRECT_ADDRESSES.get(host, [])


def test_public_redirect_chain_follows_and_revalidates_each_hop():
    # A public http -> https -> www chain is normal for a pasted link: the body
    # must come from the canonical final URL, and each hop is pinned to its own
    # freshly validated addresses rather than a re-resolution.
    chain = {
        "http://public.test/start": ("https://public.test/moved", 302),
        "https://public.test/moved": ("https://www.public.test/article", 301),
    }
    calls: list[tuple[str, tuple[str, ...]]] = []

    def fetch(url: str, addresses: list[str]):
        calls.append((url, tuple(addresses)))
        target = chain.get(url)
        if target is not None:
            location, status = target
            return b"", status, {"location": location}
        return b"<html>body</html>", 200, {"Content-Type": "text/html"}

    body, canonical, status, _headers = fetch_public(
        "http://public.test/start", resolver=redirect_resolver, fetch=fetch
    )
    assert body == b"<html>body</html>"
    assert status == 200
    assert canonical.url == "https://www.public.test/article"
    assert calls == [
        ("http://public.test/start", ("8.8.8.8",)),
        ("https://public.test/moved", ("8.8.8.8",)),
        ("https://www.public.test/article", ("1.1.1.1",)),
    ]


def test_public_redirect_to_private_is_refused_before_fetching_it():
    calls: list[str] = []

    def fetch(url: str, addresses: list[str]):
        calls.append(url)
        return b"", 302, {"Location": "http://private.test/landing"}

    with pytest.raises(PrivateTargetError):
        fetch_public("https://public.test/start", resolver=redirect_resolver, fetch=fetch)
    # The private hop is classified from its validated resolution and never
    # dialed.
    assert calls == ["https://public.test/start"]


def test_redirect_without_location_is_refused():
    def fetch(url: str, addresses: list[str]):
        return b"", 302, {}

    with pytest.raises(UrlValidationError):
        fetch_public("https://public.test/start", resolver=redirect_resolver, fetch=fetch)


def test_redirect_chain_has_a_hop_limit():
    def fetch(url: str, addresses: list[str]):
        return b"", 302, {"Location": "https://public.test/again"}

    with pytest.raises(UrlValidationError):
        fetch_public(
            "https://public.test/start",
            resolver=redirect_resolver,
            fetch=fetch,
            max_hops=2,
        )


class _Redirector(http.server.BaseHTTPRequestHandler):
    target = ""

    def do_HEAD(self):
        self.send_response(302)
        self.send_header("Location", self.target)
        self.end_headers()

    def log_message(self, *args):  # noqa: D102
        pass


class _PrivateTarget(http.server.BaseHTTPRequestHandler):
    contacted = 0

    def do_HEAD(self):
        type(self).contacted += 1
        self.send_response(200)
        self.end_headers()

    def do_GET(self):
        type(self).contacted += 1
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):  # noqa: D102
        pass


def test_pinned_probe_reports_a_redirect_without_contacting_it():
    # The real probe reports the 302 Location and never contacts the hop, so
    # check_redirects classifies the next hop before that address is dialed.
    redirector = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _Redirector)
    private = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _PrivateTarget)
    _Redirector.target = f"http://127.0.0.1:{private.server_address[1]}/private"
    _PrivateTarget.contacted = 0
    for server in (redirector, private):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        location, status = _probe_pinned(
            f"http://127.0.0.1:{redirector.server_address[1]}/start", ["127.0.0.1"]
        )
        assert status == "302"
        assert location == f"http://127.0.0.1:{private.server_address[1]}/private"
        assert _PrivateTarget.contacted == 0
    finally:
        redirector.shutdown()
        private.shutdown()


def test_pinned_fetch_never_consults_the_system_proxy(monkeypatch):
    # A configured OS proxy (the Windows registry on a Clash machine) must not
    # turn the pinned dial into a CONNECT to the local proxy port: the validated
    # address is the peer, and a fake-IP answer is only reachable by dialing it.
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _PrivateTarget)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    def forbid_proxies():
        raise AssertionError("fetch_pinned consulted the system proxy")

    monkeypatch.setattr(urllib.request, "getproxies", forbid_proxies)
    try:
        _body, status, _headers = fetch_pinned(
            f"http://127.0.0.1:{server.server_address[1]}/",
            ["127.0.0.1"],
            method="HEAD",
        )
        assert status == 200
    finally:
        server.shutdown()
