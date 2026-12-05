"""Public-URL validation for the ``web_link`` pipeline.

A pasted link is refused unless every hop is a well-formed public http(s) URL.
The check runs in two layers:

1. ``validate_public_url`` parses the URL and rejects userinfo, fragments and
   queries, then resolves the hostname and requires every address to be on the
   public internet (loopback, link-local, site-local, reserved and multicast
   ranges are refused).
2. ``check_redirects`` re-runs the address check for every redirect hop so a
   public-looking URL that bounces to ``127.0.0.1`` is refused before any body
   is fetched.

The resolver and fetcher are small injectable seams so the driver and the unit
suite can test the exact classification without the network; the product path
uses the real ``socket`` resolver and an ``urllib`` fetcher.
"""

from __future__ import annotations

import ipaddress
import socket
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Callable, Iterable

from .errors import PrivateTargetError, UrlValidationError

__all__ = [
    "CanonicalUrl",
    "check_redirects",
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


def validate_public_url(
    url: str,
    *,
    resolver: Resolver | None = None,
) -> CanonicalUrl:
    """Parse, canonicalize and public-check one URL.

    Refuses a missing scheme, userinfo, a fragment, a query, an empty host or a
    hostname that resolves to a non-public address. Returns the canonical URL
    with any port normalized into the authority.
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
        raise UrlValidationError("a fragment is not a durable link")
    if parts.query:
        raise UrlValidationError("a query is not a durable link")
    host = parts.hostname
    if host.endswith("."):
        host = host[:-1]
    port = parts.port
    resolved = (resolver if resolver is not None else resolve_host)(host, port or 443)
    if not resolved:
        raise UrlValidationError(f"host {host!r} does not resolve")
    for address in resolved:
        if not is_public_ip(address):
            raise PrivateTargetError(f"host {host!r} resolves to a non-public address")
    authority = f"{host}:{port}" if port is not None else host
    canonical = urllib.parse.urlunsplit((parts.scheme, authority, parts.path, "", ""))
    return CanonicalUrl(
        url=canonical,
        scheme=parts.scheme,
        host=host,
        port=port,
        path=parts.path or "/",
    )


def check_redirects(
    url: str,
    *,
    resolver: Resolver | None = None,
    fetcher: Fetcher | None = None,
    max_hops: int = 5,
) -> CanonicalUrl:
    """Validate every hop of a redirect chain and return the final URL.

    A ``fetcher`` returns ``(final_url, status)`` for a request that does not
    follow redirects; the default uses ``urllib`` with redirects disabled. Each
    hop is re-validated so a chain that ends on a private address is refused.
    """

    current = validate_public_url(url, resolver=resolver)
    for _ in range(max_hops):
        if fetcher is None:
            final, status = _urllib_fetch(current.url)
        else:
            final, status = fetcher(current.url)
        if status.startswith("3") and final and final != current.url:
            current = validate_public_url(final, resolver=resolver)
            continue
        return current
    raise UrlValidationError(f"redirect chain exceeds {max_hops} hops")


def _urllib_fetch(url: str) -> tuple[str, str]:
    request = urllib.request.Request(url, method="HEAD")
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.geturl(), str(response.status)
    except Exception as error:  # noqa: BLE001 - classified by the caller
        raise UrlValidationError(f"redirect probe failed: {error}") from error
