"""Per-platform cookie decryption adapters.

Real Keychain, DPAPI and Full Disk Access are OS facilities that a fixture
environment cannot exercise. Each adapter therefore separates the pure
decryption (which runs against fixed AES vectors) from the key/material
retrieval (a single injectable seam). Tests inject fixtures at every seam; the
real seams are ``NOT VERIFIED`` and must be re-run on real macOS and Windows.

The AES primitives come from the locked yt-dlp bundle, the same ones its own
cookie extractor uses, so the adapter and the bundled extractor cannot drift.
"""

from __future__ import annotations

import hashlib
import struct
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Callable

from .errors import CookieError, VideoLinkError
from .model import CookieRecord

_MAC_IV = b" " * 16
_MAC_KEY_SALT = b"saltysalt"
_MAC_KEY_ITERATIONS = 1003
_MAC_KEY_LENGTH = 16
_HASH_PREFIX_LENGTH = 32
_META_VERSION_WITH_HASH_PREFIX = 24
_GCM_NONCE_LENGTH = 12
_GCM_TAG_LENGTH = 16
_V10_PREFIX = b"v10"
_MAC_EPOCH = datetime(2001, 1, 1, tzinfo=timezone.utc)


def derive_mac_key(password: str) -> bytes:
    """PBKDF2-SHA1 key derivation used by Chromium on macOS."""
    return hashlib.pbkdf2_hmac(
        "sha1",
        password.encode("utf-8"),
        _MAC_KEY_SALT,
        _MAC_KEY_ITERATIONS,
        _MAC_KEY_LENGTH,
    )


def mac_decrypt_v10(
    ciphertext: bytes,
    key: bytes,
    *,
    meta_version: int = 0,
) -> str | None:
    """Decrypt one macOS Chromium ``v10`` value (AES-128-CBC)."""
    from yt_dlp.aes import aes_cbc_decrypt_bytes, unpad_pkcs7

    try:
        plaintext = unpad_pkcs7(aes_cbc_decrypt_bytes(ciphertext, key, _MAC_IV))
    except (ValueError, TypeError):
        return None
    return _decode_plaintext(plaintext, meta_version)


def windows_decrypt_v10(
    ciphertext: bytes,
    key: bytes,
    *,
    meta_version: int = 0,
) -> str | None:
    """Decrypt one Windows Chromium ``v10`` value (AES-256-GCM)."""
    from yt_dlp.cookies import aes_gcm_decrypt_and_verify_bytes

    if len(ciphertext) < _GCM_NONCE_LENGTH + _GCM_TAG_LENGTH:
        return None
    nonce = ciphertext[:_GCM_NONCE_LENGTH]
    tag = ciphertext[-_GCM_TAG_LENGTH:]
    body = ciphertext[_GCM_NONCE_LENGTH:-_GCM_TAG_LENGTH]
    try:
        plaintext = bytes(aes_gcm_decrypt_and_verify_bytes(body, key, tag, nonce))
    except (ValueError, TypeError):
        return None
    return _decode_plaintext(plaintext, meta_version)


def _decode_plaintext(plaintext: bytes, meta_version: int) -> str | None:
    if meta_version >= _META_VERSION_WITH_HASH_PREFIX:
        if len(plaintext) < _HASH_PREFIX_LENGTH:
            return None
        plaintext = plaintext[_HASH_PREFIX_LENGTH:]
    try:
        return plaintext.decode("utf-8")
    except UnicodeDecodeError:
        return None


def decrypt_chromium_value(
    encrypted_value: bytes,
    key: bytes,
    *,
    meta_version: int = 0,
    platform: str = "macos",
) -> str | None:
    """Decrypt one Chromium cookie value, dispatching on its version prefix.

    ``v10``/``v11`` values go through the platform cipher; any other prefix is
    macOS "old data" stored as plaintext and is returned verbatim. Windows
    non-``v10`` values are DPAPI-encrypted and are *not* plaintext, so the
    caller must pass them to :meth:`DpapiAdapter.unprotect` instead.
    """
    version = encrypted_value[:3]
    if version == _V10_PREFIX:
        if platform == "windows":
            return windows_decrypt_v10(encrypted_value[3:], key, meta_version=meta_version)
        return mac_decrypt_v10(encrypted_value[3:], key, meta_version=meta_version)
    return encrypted_value.decode("utf-8")


class MacKeychain:
    """Fetches a Chromium ``<Browser> Safe Storage`` password from the keychain.

    The ``runner`` seam receives the ``security`` argv and returns
    ``(exit_code, stdout)``; production uses a ``security`` subprocess and the
    real macOS keychain. A non-zero exit or empty password is reported as
    ``VL_KEYCHAIN_DENIED`` and never retried automatically.
    """

    def __init__(
        self,
        keyring_name: str,
        *,
        runner: Callable[[list[str]], tuple[int, str]] | None = None,
    ) -> None:
        self._keyring_name = keyring_name
        self._runner = runner or _security_runner

    def fetch(self) -> str:
        command = [
            "security",
            "find-generic-password",
            "-w",
            "-a",
            self._keyring_name,
            "-s",
            f"{self._keyring_name} Safe Storage",
        ]
        try:
            exit_code, stdout = self._runner(command)
        except OSError as error:
            raise CookieError(
                VideoLinkError.KEYCHAIN_DENIED,
                detail="keychain lookup failed",
            ) from error
        password = stdout.rstrip("\n")
        if exit_code != 0 or not password:
            raise CookieError(
                VideoLinkError.KEYCHAIN_DENIED,
                detail="keychain access was denied",
            )
        return password


def _security_runner(command: list[str]) -> tuple[int, str]:
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    return result.returncode, result.stdout


class DpapiAdapter:
    """Windows DPAPI ``CryptUnprotectData`` seam.

    ``unprotect`` is injected in tests; the real implementation lives behind
    ``_crypt_unprotect_data`` and is only importable on Windows. An ABE or DPAPI
    failure is reported as ``VL_COOKIE_ABE``.
    """

    def unprotect(self, encrypted: bytes) -> bytes:
        try:
            return _crypt_unprotect_data(encrypted)
        except OSError as error:
            raise CookieError(
                VideoLinkError.COOKIE_ABE,
                detail="DPAPI/ABE decryption failed",
            ) from error


def _crypt_unprotect_data(encrypted: bytes) -> bytes:  # pragma: no cover - Windows only
    import sys

    if sys.platform not in ("win32", "cygwin"):
        raise OSError("DPAPI is only available on Windows")
    # NOT VERIFIED: real DPAPI/ABE call; requires a Windows host with a
    # Chromium profile. The ctypes shape mirrors yt-dlp's `_decrypt_windows_dpapi`.
    import ctypes
    import ctypes.wintypes

    class DataBlob(ctypes.Structure):
        _fields_ = [
            ("cbData", ctypes.wintypes.DWORD),
            ("pbData", ctypes.POINTER(ctypes.c_char)),
        ]

    blob_in = DataBlob(len(encrypted), ctypes.cast(encrypted, ctypes.POINTER(ctypes.c_char)))
    blob_out = DataBlob()
    if not ctypes.windll.crypt32.CryptUnprotectData(
        ctypes.byref(blob_in), None, None, None, None, 0, ctypes.byref(blob_out)
    ):
        raise OSError("CryptUnprotectData failed")
    try:
        return ctypes.string_at(blob_out.pbData, blob_out.cbData)
    finally:
        ctypes.windll.kernel32.LocalFree(blob_out.pbData)


def _mac_absolute_time_to_posix(seconds: float) -> int:
    return int((_MAC_EPOCH + timedelta(seconds=seconds)).timestamp())


class _SafariParser:
    """Minimal Safari ``Cookies.binarycookies`` reader (big/little endian mix)."""

    def __init__(self, data: bytes) -> None:
        self._data = data
        self.cursor = 0

    def read_bytes(self, count: int) -> bytes:
        if count < 0 or self.cursor + count > len(self._data):
            raise ValueError("truncated Safari cookies database")
        chunk = self._data[self.cursor : self.cursor + count]
        self.cursor += count
        return chunk

    def read_uint(self, *, big_endian: bool = False) -> int:
        return struct.unpack(">I" if big_endian else "<I", self.read_bytes(4))[0]

    def read_double(self) -> float:
        return struct.unpack("<d", self.read_bytes(8))[0]

    def read_cstring(self) -> str:
        end = self._data.find(b"\x00", self.cursor)
        if end < 0:
            raise ValueError("unterminated string in Safari cookies database")
        value = self._data[self.cursor:end]
        self.cursor = end + 1
        return value.decode("utf-8")

    def skip_to(self, offset: int) -> None:
        if offset < self.cursor:
            raise ValueError("Safari cookies offset moved backwards")
        self.cursor = offset


def parse_binarycookies(data: bytes) -> tuple[CookieRecord, ...]:
    """Parse a Safari ``Cookies.binarycookies`` blob into cookie records."""
    parser = _SafariParser(data)
    if parser.read_bytes(4) != b"cook":
        raise CookieError(
            VideoLinkError.BROWSER_NOT_FOUND,
            detail="not a Safari cookies database",
        )
    page_count = parser.read_uint(big_endian=True)
    page_sizes = [parser.read_uint(big_endian=True) for _ in range(page_count)]

    records: list[CookieRecord] = []
    for page_size in page_sizes:
        page = parser.read_bytes(page_size)
        records.extend(_parse_safari_page(page))
    return tuple(records)


def _parse_safari_page(page: bytes) -> list[CookieRecord]:
    parser = _SafariParser(page)
    if parser.read_bytes(4) != b"\x00\x00\x01\x00":
        raise CookieError(
            VideoLinkError.BROWSER_NOT_FOUND,
            detail="invalid Safari cookies page header",
        )
    cookie_count = parser.read_uint()
    offsets = [parser.read_uint() for _ in range(cookie_count)]
    records: list[CookieRecord] = []
    for offset in offsets:
        record = _parse_safari_record(page[offset:])
        if record is not None:
            records.append(record)
    return records


def _parse_safari_record(record: bytes) -> CookieRecord | None:
    parser = _SafariParser(record)
    parser.read_uint()  # record_size, in bytes
    parser.skip_to(8)
    flags = parser.read_uint()
    parser.skip_to(16)
    domain_offset = parser.read_uint()
    name_offset = parser.read_uint()
    path_offset = parser.read_uint()
    value_offset = parser.read_uint()
    parser.skip_to(40)
    expires = _mac_absolute_time_to_posix(parser.read_double())
    try:
        parser.skip_to(domain_offset)
        domain = parser.read_cstring()
        parser.skip_to(name_offset)
        name = parser.read_cstring()
        parser.skip_to(path_offset)
        path = parser.read_cstring()
        parser.skip_to(value_offset)
        value = parser.read_cstring()
    except (ValueError, UnicodeDecodeError):
        return None
    return CookieRecord(
        name=name,
        value=value,
        domain=domain,
        path=path,
        secure=bool(flags & 0x0001),
        expires=None if expires <= 0 else expires,
    )


class SafariCookieFile:
    """Reads the Safari cookie file with a Full Disk Access gate."""

    def __init__(self, path: str | Path) -> None:
        self._path = Path(path)

    def read(self) -> bytes:
        try:
            return self._path.read_bytes()
        except PermissionError as error:
            raise CookieError(
                VideoLinkError.SAFARI_PERMISSION,
                detail="Full Disk Access is not granted",
            ) from error
        except OSError as error:
            raise CookieError(
                VideoLinkError.BROWSER_NOT_FOUND,
                detail="Safari cookies file is not readable",
            ) from error


__all__ = [
    "DpapiAdapter",
    "MacKeychain",
    "SafariCookieFile",
    "decrypt_chromium_value",
    "derive_mac_key",
    "mac_decrypt_v10",
    "parse_binarycookies",
    "windows_decrypt_v10",
]
