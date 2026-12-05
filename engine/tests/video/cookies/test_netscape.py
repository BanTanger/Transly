"""Netscape cookies.txt import: validation, filtering, domain matching."""

from __future__ import annotations

import io

import pytest

from transly_engine.video.cookies import CookieError, VideoLinkError, host_matches
from transly_engine.video.cookies.netscape import import_cookie_jar

YOUTUBE_URL = "https://www.youtube.com/watch?v=abcdef"


def _text(lines: list[str]) -> bytes:
    return "\n".join(lines).encode("utf-8")


def _valid(domain=".youtube.com", value="session-cookie") -> bytes:
    return _text(["# Netscape HTTP Cookie File", f"{domain}\tTRUE\t/\tFALSE\t0\tSID\t{value}"])


def _jar_cookie_values(jar) -> list[str]:
    return [cookie.value for cookie in jar]


def test_valid_lf_import() -> None:
    jar = import_cookie_jar(_valid(), YOUTUBE_URL)
    assert _jar_cookie_values(jar) == ["session-cookie"]


def test_valid_crlf_import() -> None:
    data = b"# Netscape HTTP Cookie File\r\n.youtube.com\tTRUE\t/\tFALSE\t0\tSID\tv\r\n"
    jar = import_cookie_jar(data, YOUTUBE_URL)
    assert _jar_cookie_values(jar) == ["v"]


def test_http_only_line_is_parsed() -> None:
    data = _text(
        [
            "# Netscape HTTP Cookie File",
            "#HttpOnly_.youtube.com\tTRUE\t/\tFALSE\t0\tSID\thttp-only-v",
        ]
    )
    jar = import_cookie_jar(data, YOUTUBE_URL)
    assert _jar_cookie_values(jar) == ["http-only-v"]


def test_empty_cookie_value_accepted() -> None:
    # A valid 7-field line with an empty value ends in a tab; it must not be
    # rejected as a 6-field line.
    data = _text(["# Netscape HTTP Cookie File", ".youtube.com\tTRUE\t/\tFALSE\t0\tSID\t"])
    jar = import_cookie_jar(data, YOUTUBE_URL)
    assert _jar_cookie_values(jar) == [""]


def test_value_leading_and_trailing_spaces_preserved() -> None:
    data = _text(
        ["# Netscape HTTP Cookie File", ".youtube.com\tTRUE\t/\tFALSE\t0\tSID\t  padded  "]
    )
    jar = import_cookie_jar(data, YOUTUBE_URL)
    assert _jar_cookie_values(jar) == ["  padded  "]


def test_google_auth_cookie_kept_for_youtube() -> None:
    # YouTube sign-in uses Google cookies; the fixed auth-domain whitelist keeps
    # them even though .google.com is not a suffix of the target host.
    data = _valid(domain=".google.com", value="auth-cookie")
    jar = import_cookie_jar(data, YOUTUBE_URL)
    assert _jar_cookie_values(jar) == ["auth-cookie"]


def test_bare_public_suffix_domain_dropped() -> None:
    # A cookie whose domain is a bare public suffix ("com") must never match.
    data = _valid(domain="com", value="x")
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_NO_MATCH


def test_invalid_header_rejected() -> None:
    with pytest.raises(CookieError) as error:
        import_cookie_jar(_text(["not a cookie file"]), YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID
    assert error.value.line == 1


def test_bad_field_count_reports_line() -> None:
    data = _text(
        ["# Netscape HTTP Cookie File", ".youtube.com\tTRUE\t/\tFALSE\t0\tSID"]
    )
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID
    assert error.value.line == 2


def test_nul_byte_rejected() -> None:
    data = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tFALSE\t0\tSID\tv\x00\n"
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID


def test_invalid_utf8_rejected() -> None:
    data = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tFALSE\t0\tSID\t\xff\xfe\n"
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID


def test_expired_cookie_dropped() -> None:
    data = _text(
        [
            "# Netscape HTTP Cookie File",
            ".youtube.com\tTRUE\t/\tFALSE\t1\tSID\texpired",
        ]
    )
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_NO_MATCH


def test_non_target_domain_dropped() -> None:
    data = _valid(domain=".example.com")
    with pytest.raises(CookieError) as error:
        import_cookie_jar(data, YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_NO_MATCH


def test_oversized_file_rejected(monkeypatch) -> None:
    from transly_engine.video.cookies import netscape

    monkeypatch.setattr(netscape, "MAX_FILE_BYTES", 8)
    with pytest.raises(CookieError) as error:
        import_cookie_jar(io.BytesIO(b"x" * 100), YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID


def test_too_many_cookies_rejected(monkeypatch) -> None:
    from transly_engine.video.cookies import netscape

    monkeypatch.setattr(netscape, "MAX_COOKIES", 2)
    lines = ["# Netscape HTTP Cookie File"]
    for index in range(3):
        lines.append(f".youtube.com\tTRUE\t/\tFALSE\t0\tname{index}\tvalue{index}")
    with pytest.raises(CookieError) as error:
        import_cookie_jar(_text(lines), YOUTUBE_URL)
    assert error.value.code is VideoLinkError.COOKIE_FILE_INVALID


def test_jar_never_writes_to_disk(tmp_path) -> None:
    jar = import_cookie_jar(_valid(), YOUTUBE_URL)
    assert jar.filename is None
    assert not list(tmp_path.iterdir())


@pytest.mark.parametrize(
    ("host", "domain", "expected"),
    [
        ("www.youtube.com", ".youtube.com", True),
        ("youtube.com", ".youtube.com", True),
        ("evil-youtube.com", ".youtube.com", False),
        ("www.youtube.com", "youtube.com", True),
        ("www.youtube.com", ".example.com", False),
        ("WWW.YOUTUBE.COM", ".youtube.com", True),
        ("www.youtube.com", "com", False),
    ],
)
def test_host_matches(host: str, domain: str, expected: bool) -> None:
    assert host_matches(host, domain) is expected
