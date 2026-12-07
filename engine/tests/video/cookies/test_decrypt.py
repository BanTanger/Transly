"""Per-platform decryption: fixed AES vectors, key derivation, Safari parser."""

from __future__ import annotations

import struct
from pathlib import Path

import pytest

from transly_engine.video.cookies import (
    CookieError,
    CookieRecord,
    VideoLinkError,
    derive_mac_key,
    mac_decrypt_v10,
    parse_binarycookies,
    windows_decrypt_v10,
)
from transly_engine.video.cookies.decrypt import MacKeychain, SafariCookieFile

# Independent vectors computed with the `cryptography` package (a different AES
# implementation from the yt-dlp bundle the adapters use).
MAC_KEY = bytes.fromhex("d9a09d499b4e1b7461f28e67972c6dbd")  # PBKDF2("peanuts")
MAC_CIPHERTEXT = bytes.fromhex(
    "f9d17829c49e85abaf73c39463499372f9483b75b486f6f517e012fb75c5dccf"
)  # AES-128-CBC("session-token-123", IV = 16 spaces)

GCM_KEY = bytes(range(32))
GCM_BLOB = bytes.fromhex(
    "000102030405060708090a0b"  # 12-byte nonce
    "2061bb36a68aad70e424bafdd0850d08"  # ciphertext of "gcm-cookie-value"
    "b5c636b985f832ba164931c8b7883d87"  # 16-byte auth tag
)


def test_derive_mac_key_known_vector() -> None:
    assert derive_mac_key("peanuts") == MAC_KEY


def test_mac_decrypt_v10_known_vector() -> None:
    assert mac_decrypt_v10(MAC_CIPHERTEXT, MAC_KEY) == "session-token-123"


def test_windows_decrypt_v10_known_vector() -> None:
    assert windows_decrypt_v10(GCM_BLOB, GCM_KEY) == "gcm-cookie-value"


def test_mac_decrypt_v10_strips_hash_prefix() -> None:
    from yt_dlp.aes import aes_cbc_encrypt_bytes

    key = derive_mac_key("peanuts")
    plaintext = b"H" * 32 + b"real-value"  # 32-byte domain hash prefix + value
    ciphertext = bytes(aes_cbc_encrypt_bytes(plaintext, key, b" " * 16))
    assert mac_decrypt_v10(ciphertext, key, meta_version=24) == "real-value"
    # Without the hash-prefix flag the prefix is returned verbatim.
    assert mac_decrypt_v10(ciphertext, key) == "H" * 32 + "real-value"


def test_mac_decrypt_v10_wrong_key_does_not_recover_value() -> None:
    # AES-CBC has no authentication tag, so a wrong key can still produce
    # decodable garbage. The guarantee is only that it never yields the real
    # value; GCM (Windows v10) is the path that returns None on a wrong key.
    wrong_key = derive_mac_key("not-the-password")
    assert mac_decrypt_v10(MAC_CIPHERTEXT, wrong_key) != "session-token-123"


def test_windows_decrypt_v10_wrong_key_returns_none() -> None:
    wrong_key = bytes([0xAB] * 32)
    assert windows_decrypt_v10(GCM_BLOB, wrong_key) is None


def test_keychain_denied_on_refusal() -> None:
    keychain = MacKeychain("Chrome", runner=lambda _: (1, ""))
    with pytest.raises(CookieError) as error:
        keychain.fetch()
    assert error.value.code is VideoLinkError.KEYCHAIN_DENIED


def test_keychain_returns_password() -> None:
    keychain = MacKeychain("Chrome", runner=lambda _: (0, "secret-pass\n"))
    assert keychain.fetch() == "secret-pass"


def test_safari_permission_denied(monkeypatch) -> None:
    reader = SafariCookieFile("/Library/Cookies/Cookies.binarycookies")

    def deny(_path):
        raise PermissionError("operation not permitted")

    monkeypatch.setattr(Path, "read_bytes", deny)
    with pytest.raises(CookieError) as error:
        reader.read()
    assert error.value.code is VideoLinkError.SAFARI_PERMISSION


def _mac_absolute(expires_posix: int) -> float:
    return float(expires_posix - 978307200)  # seconds since 2001-01-01


def _build_record(domain: str, name: str, path: str, value: str, secure: bool) -> bytes:
    header_size = 56
    domain_off = header_size
    name_off = domain_off + len(domain) + 1
    path_off = name_off + len(name) + 1
    value_off = path_off + len(path) + 1
    mac_time = _mac_absolute(1_800_000_000)
    body = struct.pack("<I", 0)  # record_size filled below
    body += b"\x00\x00\x00\x00"  # unknown field 1
    body += struct.pack("<I", 0x1 if secure else 0x0)
    body += b"\x00\x00\x00\x00"  # unknown field 2
    body += struct.pack("<IIII", domain_off, name_off, path_off, value_off)
    body += b"\x00" * 8  # unknown field 3
    body += struct.pack("<dd", mac_time, mac_time)
    strings = (
        domain.encode() + b"\x00"
        + name.encode() + b"\x00"
        + path.encode() + b"\x00"
        + value.encode() + b"\x00"
    )
    record = body + strings
    return struct.pack("<I", len(record)) + record[4:]


def _build_page(records: list[bytes]) -> bytes:
    page = b"\x00\x00\x01\x00" + struct.pack("<I", len(records))
    cursor = 4 + 4 + 4 * len(records)
    offsets: list[int] = []
    for record in records:
        offsets.append(cursor)
        cursor += len(record)
    for offset in offsets:
        page += struct.pack("<I", offset)
    for record in records:
        page += record
    return page


def _build_binarycookies(records: list[bytes]) -> bytes:
    page = _build_page(records)
    return b"cook" + struct.pack(">I", 1) + struct.pack(">I", len(page)) + page


def test_parse_binarycookies_round_trip() -> None:
    record = _build_record(".youtube.com", "SID", "/", "safari-value", secure=True)
    data = _build_binarycookies([record])

    records = parse_binarycookies(data)
    assert records == (
        CookieRecord(
            name="SID",
            value="safari-value",
            domain=".youtube.com",
            path="/",
            secure=True,
            expires=1_800_000_000,
        ),
    )


def test_parse_binarycookies_rejects_non_safari_blob() -> None:
    with pytest.raises(CookieError) as error:
        parse_binarycookies(b"not a safari db")
    assert error.value.code is VideoLinkError.BROWSER_NOT_FOUND


def test_parse_binarycookies_independent_fixture() -> None:
    # One Cookie.binarycookies blob produced independently of this module's
    # helpers: a 56-byte record header, then domain\0 name\0 path\0 value\0.
    # It guards the round-trip builder above against a parser-and-builder bug
    # that mirror each other (the offsets and the double are hardcoded here).
    blob = bytes.fromhex(
        "636f6f6b"  # "cook"
        "00000001"  # page_count = 1 (big-endian)
        "00000065"  # page_size = 101 (big-endian)
        "00000100"  # page header
        "01000000"  # cookie_count = 1 (little-endian)
        "0c000000"  # record offset = 12
        "59000000"  # record_size = 89
        "00000000"  # unknown field 1
        "00000000"  # flags = 0 (not secure)
        "00000000"  # unknown field 2
        "38000000"  # domain offset = 56
        "45000000"  # name offset = 69
        "49000000"  # path offset = 73
        "4b000000"  # value offset = 75
        "0000000000000000"  # unknown field 3
        "000000401482c541"  # expires = 721692800.0 (seconds since 2001-01-01)
        "000000401482c541"  # creation = 721692800.0
        "2e6578616d706c652e636f6d00"  # ".example.com\0"
        "53494400"  # "SID\0"
        "2f00"  # "/\0"
        "696e6469652d6669787475726500"  # "indie-fixture\0"
    )
    records = parse_binarycookies(blob)
    assert records == (
        CookieRecord(
            name="SID",
            value="indie-fixture",
            domain=".example.com",
            path="/",
            secure=False,
            expires=1_700_000_000,
        ),
    )
