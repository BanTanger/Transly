"""Public-URL validation for the ``web_link`` pipeline.

A pasted link is refused unless every hop is a well-formed public http(s) URL.
The check runs in two layers:

1. ``validate_public_url`` parses the URL, rejects userinfo and queries, drops
   a client-side fragment, then resolves the hostname and keeps the public
   addresses (loopback, link-local, site-local, reserved and multicast answers
   are dropped). A name with no public answer is refused; a name answered only
   by a TUN proxy's fake-IP sentinel is accepted, because the proxy owns that
   connection (see :mod:`transly_engine.net_targets`). Every later request dials
   only the approved addresses, so a non-public answer never becomes a peer.
2. ``check_redirects`` re-runs the address check for every redirect hop and
   probes each hop only at that hop's approved addresses, so a public-looking
   URL that bounces to ``127.0.0.1`` is refused before that address is dialed.
3. ``fetch_public`` fetches the body the same way: every redirect hop is
   re-validated and dialed only at the addresses that validation approved, and
   the body comes from the canonical final URL.

The resolver and fetcher are small injectable seams so the driver and the unit
suite can test the exact classification without the network; the product path
uses the real ``socket`` resolver and an ``urllib`` fetcher.
"""

from __future__ import annotations

import http.client
import ipaddress
import socket
import ssl
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Callable, Iterable

from transly_engine.net_targets import is_fake_ip_answer

from .errors import PrivateTargetError, UrlValidationError, WebLinkError

__all__ = [
    "CanonicalUrl",
    "check_redirects",
    "fetch_pinned",
    "fetch_public",
    "is_public_ip",
    "resolve_host",
    "validate_public_url",
]

_ALLOWED_SCHEMES = frozenset({"http", "https"})

# The address ranges a pasted link must never resolve to, plus a few more
# reserved ranges a desktop tool should treat as non-public.
_RESERVED = (
    ipaddress.ip_network("0.0.0.0/8"),
    ipaddress.ip_network("10.0.0.0/8"),
    ipaddress.ip_network("100.64.0.0/10"),
    ipaddress.ip_network("127.0.0.0/8"),
    ipaddress.ip_network("169.254.0.0/16"),
    ipaddress.ip_network("172.16.0.0/12"),
    ipaddress.ip_network("192.0.0.0/24"),
    ipaddress.ip_network("192.0.2.0/24"),
    ipaddress.ip_network("192.168.0.0/16"),
    ipaddress.ip_network("198.18.0.0/15"),
    ipaddress.ip_network("198.51.100.0/24"),
    ipaddress.ip_network("203.0.113.0/24"),
    ipaddress.ip_network("224.0.0.0/4"),
    ipaddress.ip_network("240.0.0.0/4"),
    ipaddress.ip_network("::/128"),
    ipaddress.ip_network("::1/128"),
    ipaddress.ip_network("::ffff:0:0/96"),
    ipaddress.ip_network("64:ff9b::/96"),
    ipaddress.ip_network("100::/64"),
    ipaddress.ip_network("2001:db8::/32"),
    ipaddress.ip_network("fc00::/7"),
    ipaddress.ip_network("fe80::/10"),
    ipaddress.ip_network("ff00::/8"),
)


@dataclass(frozen=True, slots=True)
class CanonicalUrl:
    """A validated public URL with credentials, query and fragment removed."""

    url: str
    scheme: str
    host: str
    port: int | None
    path: str

    @property
    def origin(self) -> str:
        if self.port is None:
            return f"{self.scheme}://{self.host}"
        return f"{self.scheme}://{self.host}:{self.port}"


Resolver = Callable[[str, int], Iterable[str]]
Fetcher = Callable[[str], tuple[str, str]]


def is_public_ip(address: str) -> bool:
    """True when ``address`` is a global unicast address on the public internet."""

    try:
        parsed = ipaddress.ip_address(address)
    except ValueError:
        return False
    if parsed.is_private or parsed.is_loopback or parsed.is_link_local:
        return False
    if parsed.is_multicast or parsed.is_reserved or parsed.is_unspecified:
        return False
    return all(parsed not in network for network in _RESERVED)


def resolve_host(host: str, port: int = 443) -> list[str]:
    """Resolve a hostname to its address list through the real resolver.

    ``[v6]`` bracket decoration is stripped so IPv6 literals resolve cleanly.
    """

    clean = host.strip("[]")
    infos = socket.getaddrinfo(clean, port, type=socket.SOCK_STREAM)
    addresses: list[str] = []
    for info in infos:
        address = info[4][0]
        if address not in addresses:
            addresses.append(address)
    return addresses


def _split(url: str) -> urllib.parse.SplitResult:
    try:
        return urllib.parse.urlsplit(url)
    except ValueError as error:
        raise UrlValidationError(f"malformed URL: {error}") from error


def _parse_public(
    url: str,
    resolver: Resolver | None,
) -> tuple[CanonicalUrl, list[str]]:
    """Validate one URL and return its canonical form plus approved addresses.

    The approved addresses are the ones that passed the public check, so a
    caller can pin every request to exactly those and never re-resolve a
    hostname that could rebind between validation and use. A non-public answer
    next to a public one is dropped, not dialed; a fake-IP name keeps its
    sentinel answers because the local proxy owns that connection.
    """

    if not isinstance(url, str) or not url.strip():
        raise UrlValidationError("URL is empty")
    parts = _split(url)
    if parts.scheme not in _ALLOWED_SCHEMES:
        raise UrlValidationError("only http and https links are accepted")
    if not parts.hostname:
        raise UrlValidationError("URL has no host")
    if parts.username or parts.password:
        raise UrlValidationError("credentials in the URL are not accepted")
    if parts.fragment:
        # A fragment is resolved by the browser, never sent to the server: the
        # same page is fetched with or without it. Drop it so an anchor link
        # (`…/article#sec`, a reader's `#2`) is usable, and keep the query rule
        # below because a query can change what the server returns.
        parts = parts._replace(fragment="")
    if parts.query:
        raise UrlValidationError(
            "a query is not a durable link",
            WebLinkError.QUERY_NOT_DURABLE,
        )
    host = parts.hostname
    if host.endswith("."):
        host = host[:-1]
    port = parts.port
    resolved = list(
        (resolver if resolver is not None else resolve_host)(host, port or 443)
    )
    if not resolved:
        raise UrlValidationError(
            f"host {host!r} does not resolve",
            WebLinkError.HOST_UNRESOLVED,
        )
    if is_fake_ip_answer(host, resolved):
        approved = resolved
    else:
        approved = [address for address in resolved if is_public_ip(address)]
        if not approved:
            raise PrivateTargetError(
                f"host {host!r} resolves to no public address"
            )
    authority = f"{host}:{port}" if port is not None else host
    canonical = urllib.parse.urlunsplit((parts.scheme, authority, parts.path, "", ""))
    return (
        CanonicalUrl(
            url=canonical,
            scheme=parts.scheme,
            host=host,
            port=port,
            path=parts.path or "/",
        ),
        approved,
    )


def validate_public_url(
    url: str,
    *,
    resolver: Resolver | None = None,
) -> CanonicalUrl:
    """Parse, canonicalize and public-check one URL.

    Refuses a missing scheme, userinfo, a query, an empty host or a hostname
    with no public address. A fragment is dropped because the browser, not the
    server, resolves it. Returns the canonical URL with any port normalized into
    the authority.
    """

    canonical, _addresses = _parse_public(url, resolver)
    return canonical


def check_redirects(
    url: str,
    *,
    resolver: Resolver | None = None,
    fetcher: Fetcher | None = None,
    max_hops: int = 5,
) -> CanonicalUrl:
    """Validate every hop of a redirect chain and return the final URL.

    A ``fetcher`` returns ``(location, status)`` for a request that does not
    follow redirects; the default probes each hop with :func:`_probe_pinned`,
    which dials only the addresses the public check approved, so a 3xx is
    reported with its ``Location`` header and the target is never contacted.
    Each ``Location`` is re-validated through :func:`_parse_public` before the
    next probe, so a chain that bounces to a private address is refused before
    that address is dialed.
    """

    current, addresses = _parse_public(url, resolver)
    for _ in range(max_hops):
        if fetcher is None:
            final, status = _probe_pinned(current.url, addresses)
        else:
            final, status = fetcher(current.url)
        if str(status).startswith("3") and final and final != current.url:
            current, addresses = _parse_public(final, resolver)
            continue
        return current
    raise UrlValidationError(f"redirect chain exceeds {max_hops} hops")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Never follow a redirect: a 3xx is reported, not chased.

    ``redirect_request`` returning ``None`` makes ``urllib`` surface the 3xx as
    an :class:`urllib.error.HTTPError`, whose ``Location`` header names the next
    hop. The hop itself is therefore never contacted here.
    """

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: D102
        return None


def _probe_pinned(url: str, addresses: Iterable[str]) -> tuple[str, str]:
    """Probe one URL with a HEAD request dialing only the approved addresses.

    Returns ``(location, status)`` where ``location`` is the ``Location`` header
    on a 3xx response (empty otherwise) and ``status`` is the status code as a
    string, so the caller re-validates the next hop instead of following it
    here. Dialing the approved address rather than re-resolving the name keeps
    an answer the public check dropped from ever becoming a peer.
    """

    _body, status, headers = fetch_pinned(url, addresses, method="HEAD", timeout=10.0)
    return (_header(headers, "location") or ""), str(status)


class _PinnedHTTPConnection(http.client.HTTPConnection):
    """An HTTP connection that dials a fixed address for the URL's hostname."""

    def __init__(self, address: str, host: str, timeout: object = socket._GLOBAL_DEFAULT_TIMEOUT):
        self._pinned_address = address
        super().__init__(host, timeout=timeout)

    def connect(self) -> None:
        self.sock = socket.create_connection(
            (self._pinned_address, self.port), self.timeout, self.source_address
        )
        if self._tunnel_host:
            self._tunnel()


class _PinnedHTTPSConnection(http.client.HTTPSConnection):
    """An HTTPS connection dialing a fixed address but sending the real SNI."""

    def __init__(self, address: str, host: str, timeout: object = socket._GLOBAL_DEFAULT_TIMEOUT):
        self._pinned_address = address
        super().__init__(host, timeout=timeout)

    def connect(self) -> None:
        self.sock = socket.create_connection(
            (self._pinned_address, self.port), self.timeout, self.source_address
        )
        if self._tunnel_host:
            self._tunnel()
        context = self._context or ssl._create_default_https_context()
        self.sock = context.wrap_socket(self.sock, server_hostname=self.host)


class _PinnedHTTPHandler(urllib.request.HTTPHandler):
    def __init__(self, address: str):
        self._address = address
        super().__init__()

    def http_open(self, req):
        return self.do_open(
            lambda host, timeout=None, **kw: _PinnedHTTPConnection(
                self._address, host, timeout=timeout, **kw
            ),
            req,
        )


class _PinnedHTTPSHandler(urllib.request.HTTPSHandler):
    def __init__(self, address: str):
        self._address = address
        super().__init__()

    def https_open(self, req):
        return self.do_open(
            lambda host, timeout=None, **kw: _PinnedHTTPSConnection(
                self._address, host, timeout=timeout, **kw
            ),
            req,
        )


def fetch_pinned(
    url: str,
    addresses: Iterable[str],
    *,
    method: str = "GET",
    timeout: float = 20.0,
) -> tuple[bytes, int, dict[str, str]]:
    """Fetch ``url`` connecting to a validated address, never a re-resolution.

    The request dials one of ``addresses`` while the ``Host`` header and TLS SNI
    keep the URL's hostname, so a DNS rebind between validation and fetch cannot
    steer the request to a private target. Redirects are not followed here:
    :func:`fetch_public` re-validates every hop and calls this per hop, while a
    caller that only probes uses :func:`check_redirects`. A connection
    failure on one address falls through to the next validated address; an HTTP
    response (including an error status) is returned as-is.
    """

    parts = urllib.parse.urlsplit(url)
    addresses = list(addresses)
    if not addresses:
        raise UrlValidationError("no validated address to pin the fetch to")
    if parts.scheme not in _ALLOWED_SCHEMES:
        raise UrlValidationError("only http and https links are accepted")
    last_error: Exception | None = None
    for address in addresses:
        handler = _PinnedHTTPSHandler if parts.scheme == "https" else _PinnedHTTPHandler
        # Dial the validated address itself. urllib would otherwise pick up an
        # OS-configured proxy (the Windows registry on a Clash machine) and turn
        # the dial into a CONNECT to that local proxy port, which is both a
        # different peer than the one validated and broken for a fake-IP answer.
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), handler(address), _NoRedirect()
        )
        request = urllib.request.Request(url, method=method)
        request.add_header("User-Agent", "transly-web/1.0")
        try:
            with opener.open(request, timeout=timeout) as response:
                status = int(response.status)
                headers = {key: value for key, value in response.headers.items()}
                return response.read(), status, headers
        except urllib.error.HTTPError as error:
            headers = {key: value for key, value in error.headers.items()}
            return error.read(), int(error.code), headers
        except Exception as error:  # noqa: BLE001 - classified by the caller
            last_error = error
    raise UrlValidationError(f"pinned fetch failed: {last_error}") from last_error


PinnedFetcher = Callable[[str, list[str]], tuple[bytes, int, dict[str, str]]]


def _header(headers: dict[str, str], name: str) -> str | None:
    """Read one response header case-insensitively."""

    wanted = name.lower()
    for key, value in headers.items():
        if key.lower() == wanted:
            return value
    return None


def fetch_public(
    url: str,
    *,
    resolver: Resolver | None = None,
    fetch: PinnedFetcher | None = None,
    max_hops: int = 5,
) -> tuple[bytes, CanonicalUrl, int, dict[str, str]]:
    """Fetch ``url``, following only validated public redirects.

    A public http to https (or host canonicalization) redirect is normal for a
    pasted link, so every 3xx ``Location`` is re-validated and the next hop is
    fetched pinned to that hop's own validated addresses. A redirect to a
    private address is refused before it is dialed. Returns the final body, the
    canonical URL that produced it, the final status and its headers.
    """

    fetch = fetch_pinned if fetch is None else fetch
    current, addresses = _parse_public(url, resolver)
    for _ in range(max_hops + 1):
        body, status, headers = fetch(current.url, addresses)
        if 300 <= status < 400:
            location = _header(headers, "location")
            if not location:
                raise UrlValidationError(
                    f"HTTP {status} redirect without a Location header"
                )
            target = urllib.parse.urljoin(current.url, location)
            current, addresses = _parse_public(target, resolver)
            continue
        return body, current, status, headers
    raise UrlValidationError(f"redirect chain exceeds {max_hops} hops")
