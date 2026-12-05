"""In-memory cookie reading for the video link pipeline (T18).

Public surface:

- :func:`open_cookie_database_memory` — in-memory SQLite snapshot with WAL and
  stat-change rejection (replaces yt-dlp's ``_open_database_copy``).
- :func:`derive_mac_key`, :func:`mac_decrypt_v10`,
  :func:`windows_decrypt_v10`, :func:`parse_binarycookies` — per-platform
  decryption adapters.
- :func:`import_cookie_jar` — read-only Netscape ``cookies.txt`` import.
- :class:`FileAuthorization` — single-Job one-time file grant handle.
- :func:`capability`, :func:`can_initiate_read` — the eight-cell browser matrix.
- :func:`run_audit` — canary-leak scanner over the four terminal paths.

Nothing here copies a browser database, modifies the source, or writes a cookie
value to disk.
"""

from __future__ import annotations

from .authorization import FileAuthorization
from .decrypt import (
    DpapiAdapter,
    MacKeychain,
    SafariCookieFile,
    decrypt_chromium_value,
    derive_mac_key,
    mac_decrypt_v10,
    parse_binarycookies,
    windows_decrypt_v10,
)
from .errors import AuthorizationError, CookieError, VideoLinkError
from .matrix import (
    Browser,
    Cell,
    CellStatus,
    Platform,
    can_initiate_read,
    capability,
    preselect,
    requires_authorization,
)
from .model import CookieRecord
from .netscape import host_matches, import_cookie_jar
from .snapshot import (
    SourceIdentity,
    assert_source_is_current_user_browser_database,
    assert_wal_absent_or_empty,
    open_cookie_database_memory,
    source_identity,
)

__all__ = [
    "AuthorizationError",
    "Browser",
    "Cell",
    "CellStatus",
    "CookieError",
    "CookieRecord",
    "DpapiAdapter",
    "FileAuthorization",
    "MacKeychain",
    "Platform",
    "SafariCookieFile",
    "SourceIdentity",
    "VideoLinkError",
    "assert_source_is_current_user_browser_database",
    "assert_wal_absent_or_empty",
    "can_initiate_read",
    "capability",
    "decrypt_chromium_value",
    "derive_mac_key",
    "host_matches",
    "import_cookie_jar",
    "mac_decrypt_v10",
    "open_cookie_database_memory",
    "parse_binarycookies",
    "preselect",
    "requires_authorization",
    "source_identity",
    "windows_decrypt_v10",
]
