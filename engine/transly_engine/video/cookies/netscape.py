"""Read-only Netscape ``cookies.txt`` import.

The file is handed in through a single-Job read-only grant. This module only
validates and parses bytes it is given; it never writes, copies or caches the
source, never calls ``jar.save()`` and never sets ``cookiefile``. Cookie values
stay inside the returned in-memory jar.
"""

from __future__ import annotations

import http.cookiejar
import io
import re
from urllib.parse import urlsplit

from .errors import CookieError, VideoLinkError
from .model import CookieRecord

MAX_FILE_BYTES = 10 * 1024 * 1024  # 10 MiB
MAX_COOKIES = 10000
MAX_FIELD_BYTES = 64 * 1024
_VALID_HEADERS = {"# Netscape HTTP Cookie File", "# HTTP Cookie File"}
_HTTPONLY_PREFIX = "#HttpOnly_"
_COMMENT_PREFIX = "#"
_CONTROL_CHARS = re.compile(r"[\x00-\x1f\x7f]")

# Fixed per-extractor authentication-domain whitelist
# (docs/design/18-video-link.md §不落盘的内存读取适配). A cookie is kept only
# when its domain matches the target host itself or one of these fixed auth
# domains for the target site's extractor. YouTube sign-in uses Google cookies,
# so ``.google.com`` is listed for the YouTube extractor rather than discovered
# from a server response at runtime. The list is versioned with yt-dlp.
_AUTH_DOMAINS: dict[str, tuple[str, ...]] = {
    "youtube.com": (".google.com",),
}


class NetscapeCookieFile:
    """A parsed, validated Netscape file and its filtered cookie records."""

    def __init__(self, records: tuple[CookieRecord, ...]) -> None:
        self.records = records


def import_cookie_jar(source: io.BufferedIOBase | bytes, url: str):
    """Read a Netscape cookies file and build an in-memory cookie jar.

    ``source`` is the already-opened read-only grant file, or the raw bytes for
    a fixture. ``url`` is the target link, used to drop cookies whose domain is
    not a suffix match of the target host. Raises ``VL_COOKIE_FILE_INVALID`` for
    any format violation (with a 1-based line number) and
    ``VL_COOKIE_FILE_NO_MATCH`` when filtering leaves no cookie.
    """
    data = source if isinstance(source, bytes) else _read_bounded(source)
    text = _decode_utf8(data)
    records = _parse(text, url)
    return _build_jar(records)


def _read_bounded(source: io.BufferedIOBase) -> bytes:
    try:
        data = source.read(MAX_FILE_BYTES + 1)
    except OSError as error:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            detail="read failed",
        ) from error
    if len(data) > MAX_FILE_BYTES:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            detail="file exceeds 10 MiB",
        )
    return data


def _decode_utf8(data: bytes) -> str:
    if b"\x00" in data:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            detail="file contains NUL bytes",
        )
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            detail="file is not valid UTF-8",
        ) from error


def _parse(text: str, url: str) -> tuple[CookieRecord, ...]:
    lines = text.replace("\r\n", "\n").replace("\r", "\n").split("\n")
    if not lines or lines[0].strip() not in _VALID_HEADERS:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            line=1,
            detail="first line is not a Netscape HTTP Cookie File header",
        )

    target_host = _target_host(url)
    records: list[CookieRecord] = []
    for line_number, raw_line in enumerate(lines[1:], start=2):
        # Only the empty/comment decision strips; the value field must keep its
        # leading and trailing spaces and an empty value must survive (a 7-field
        # line ending in a tab has an empty final field).
        if not raw_line.strip():
            continue
        if raw_line.startswith(_COMMENT_PREFIX) and not raw_line.startswith(_HTTPONLY_PREFIX):
            continue
        record = _parse_cookie_line(raw_line, line_number)
        if record is None:
            continue
        if not _domain_allowed(target_host, record.domain):
            continue
        records.append(record)
    if len(records) > MAX_COOKIES:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            detail=f"more than {MAX_COOKIES} cookies",
        )
    if not records:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_NO_MATCH,
            detail="no cookie matches the target site",
        )
    return tuple(records)


def _parse_cookie_line(line: str, line_number: int) -> CookieRecord | None:
    fields = line.split("\t")
    if len(fields) != 7:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            line=line_number,
            detail="expected 7 tab-separated fields",
        )
    domain, include_subdomains, path, secure, expiry, name, value = fields
    if domain.startswith(_HTTPONLY_PREFIX):
        domain = domain[len(_HTTPONLY_PREFIX):]

    if not domain or not _is_safe_field(domain):
        raise CookieError(VideoLinkError.COOKIE_FILE_INVALID, line=line_number, detail="bad domain")
    if include_subdomains not in {"TRUE", "FALSE"}:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            line=line_number,
            detail="include_subdomains must be TRUE or FALSE",
        )
    if not path or not _is_safe_field(path):
        raise CookieError(VideoLinkError.COOKIE_FILE_INVALID, line=line_number, detail="bad path")
    if secure not in {"TRUE", "FALSE"}:
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            line=line_number,
            detail="secure must be TRUE or FALSE",
        )
    if not expiry.isdigit():
        raise CookieError(
            VideoLinkError.COOKIE_FILE_INVALID,
            line=line_number,
            detail="expiry must be a non-negative integer",
        )
    if not _is_safe_field(name):
        raise CookieError(VideoLinkError.COOKIE_FILE_INVALID, line=line_number, detail="bad name")
    if not _is_safe_field(value):
        raise CookieError(VideoLinkError.COOKIE_FILE_INVALID, line=line_number, detail="bad value")

    expires = int(expiry)
    if expires != 0 and expires < _now():
        return None  # expired non-session cookie is dropped

    return CookieRecord(
        name=name,
        value=value,
        domain=domain,
        path=path,
        secure=secure == "TRUE",
        expires=None if expires == 0 else expires,
    )


def _is_safe_field(value: str) -> bool:
    return len(value.encode("utf-8")) <= MAX_FIELD_BYTES and not _CONTROL_CHARS.search(value)


def _target_host(url: str) -> str:
    host = urlsplit(url).hostname or ""
    return host.lower()


def _target_site(host: str) -> str:
    """Return the registrable (site) domain used to key the auth whitelist.

    Conservative last-two-labels fallback. The only support-matrix site today
    is ``youtube.com``, so this never returns a bare TLD; a full bundled Public
    Suffix List is out of scope and the fallback keeps a narrower set for
    unknown multi-label suffixes (``co.uk``), which is the safe direction.
    """
    labels = host.rstrip(".").lower().split(".")
    return ".".join(labels[-2:]) if len(labels) >= 2 else host


def _domain_allowed(target_host: str, cookie_domain: str) -> bool:
    """Whether a cookie domain is kept for ``target_host``.

    Keeps the target host's own domain (via :func:`host_matches`) plus the fixed
    authentication-domain whitelist for the target site. Never accepts a server
    response or a bare public suffix.
    """
    if host_matches(target_host, cookie_domain):
        return True
    host = cookie_domain.lstrip(".").rstrip(".").lower()
    for auth_domain in _AUTH_DOMAINS.get(_target_site(target_host), ()):
        if host_matches(host, auth_domain):
            return True
    return False


def host_matches(host: str, cookie_domain: str) -> bool:
    """RFC 6265 domain match with a required dot boundary.

    ``host == domain`` or ``host`` is a subdomain of ``domain``. A bare suffix
    comparison (``evil-youtube.com`` vs ``youtube.com``) is rejected because the
    match must land on a label boundary, and a single-label domain (a public
    suffix such as ``com``) is rejected outright.
    """
    host = host.rstrip(".").lower()
    domain = cookie_domain.lstrip(".").rstrip(".").lower()
    if not domain:
        return False
    if "." not in domain:
        return False
    return host == domain or host.endswith("." + domain)


def _build_jar(records: tuple[CookieRecord, ...]):
    from yt_dlp.cookies import YoutubeDLCookieJar

    jar = YoutubeDLCookieJar()  # no filename, never saved to disk
    for record in records:
        cookie = http.cookiejar.Cookie(
            version=0,
            name=record.name,
            value=record.value,
            port=None,
            port_specified=False,
            domain=record.domain,
            domain_specified=True,
            domain_initial_dot=record.domain.startswith("."),
            path=record.path,
            path_specified=True,
            secure=record.secure,
            expires=record.expires,
            discard=record.expires is None,
            comment=None,
            comment_url=None,
            rest={},
        )
        jar.set_cookie(cookie)
    return jar


def _now() -> int:
    import time

    return int(time.time())


__all__ = [
    "MAX_COOKIES",
    "MAX_FIELD_BYTES",
    "MAX_FILE_BYTES",
    "NetscapeCookieFile",
    "host_matches",
    "import_cookie_jar",
]
