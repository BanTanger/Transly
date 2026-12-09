"""Outbound-target rules shared by the web-link and video-link pipelines.

Both pipelines refuse a host that resolves to a local service. They also have to
accept a machine whose DNS is answered by a TUN proxy in fake-IP mode. Clash,
mihomo and their forks answer *every* hostname from ``198.18.0.0/15`` (the RFC
2544 benchmarking range) and route the real connection themselves. Testing that
answer against the public-address ranges would refuse every public site on such
a machine while the connection would have been made by the proxy anyway.

The exception is narrow on purpose. Only a *name* whose every answer is the
sentinel is accepted; a literal address in the same range stays a reserved
target, and loopback, link-local, site-local, unspecified, multicast and
documentation answers stay refused.

A fake-IP answer carries no information about the real destination: the local
proxy resolves the name itself and its routing policy decides where the
connection goes. The app can still refuse a link that *names* an address
literally, and keeps the public check for every real answer; for a proxied name
Transly cannot re-check the destination locally and does not guarantee the proxy
refuses a private one.
"""

from __future__ import annotations

import ipaddress
from typing import Iterable

__all__ = ["PROXY_FAKE_IP", "is_fake_ip_answer", "is_proxy_sentinel"]

# The default fake-IP pool of Clash/mihomo and forks. ``/15`` also covers the
# ``198.19.0.0/16`` pool some profiles use.
PROXY_FAKE_IP = ipaddress.ip_network("198.18.0.0/15")


def is_proxy_sentinel(address: str) -> bool:
    """True when ``address`` is the fake-IP sentinel a local TUN proxy hands out."""

    try:
        parsed = ipaddress.ip_address(address)
    except ValueError:
        return False
    return parsed in PROXY_FAKE_IP


def _literal_host(host: str) -> bool:
    """True when ``host`` names an address, including trailing-dot spellings."""

    try:
        ipaddress.ip_address(host.strip("[]").rstrip("."))
    except ValueError:
        return False
    return True


def is_fake_ip_answer(host: str, addresses: Iterable[str]) -> bool:
    """True when ``host`` is a name whose every answer is the fake-IP sentinel.

    A literal address in the same range is not a fake-IP answer: the sentinel
    comes from a resolver, never from a URL the user typed.
    """

    if _literal_host(host):
        return False
    resolved = list(addresses)
    return bool(resolved) and all(is_proxy_sentinel(address) for address in resolved)
