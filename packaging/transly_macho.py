"""Mach-O and PE header helpers shared by the packager and the package auditor.

``packaging/package_build.py`` and ``scripts/audit-package.py`` both read the
staged binaries to report an architecture and a minimum OS. Keeping one magic
set and one parser here is what stops the builder and the auditor from
disagreeing about a package. Standard library only: the auditor must not need
the engine's frozen Python environment or any third-party dependency.
"""

from __future__ import annotations

import platform
import subprocess
import sys
from pathlib import Path

MACHO_MAGICS = frozenset(
    {
        b"\xcf\xfa\xed\xfe",  # 64-bit little endian
        b"\xce\xfa\xed\xfe",  # 32-bit little endian
        b"\xfe\xed\xfa\xcf",  # 64-bit big endian
        b"\xfe\xed\xfa\xce",  # 32-bit big endian
        b"\xca\xfe\xba\xbe",  # universal, 32-bit fat header
        b"\xca\xfe\xba\xbf",  # universal, 64-bit fat header
    }
)
FAT_MAGICS = frozenset({b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf"})
THIN_MAGICS = {
    b"\xcf\xfa\xed\xfe": ("<", 32),
    b"\xce\xfa\xed\xfe": ("<", 28),
    b"\xfe\xed\xfa\xcf": (">", 32),
    b"\xfe\xed\xfa\xce": (">", 28),
}
LC_BUILD_VERSION = 0x32
LC_VERSION_MIN_MACOSX = 0x24


def is_macho(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            return handle.read(4) in MACHO_MAGICS
    except OSError:
        return False


def macho_or_pe(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            header = handle.read(4)
    except OSError:
        return False
    return header in MACHO_MAGICS or header[:2] == b"MZ"


def packed_version(value: int) -> str:
    return f"{value >> 16}.{(value >> 8) & 0xFF}.{value & 0xFF}"


def thin_minimum_os(data: bytes, offset: int) -> str | None:
    """Minimum OS from one thin Mach-O slice, or ``None`` for other headers."""
    magic = data[offset : offset + 4]
    layout = THIN_MAGICS.get(magic)
    if layout is None:
        return None
    endian, header_size = layout
    if len(data) < offset + header_size:
        return None
    order = "little" if endian == "<" else "big"
    ncmds = int.from_bytes(data[offset + 16 : offset + 20], order)
    cursor = offset + header_size
    minimum = None
    for _ in range(ncmds):
        if len(data) < cursor + 8:
            break
        cmd = int.from_bytes(data[cursor : cursor + 4], order)
        cmdsize = int.from_bytes(data[cursor + 4 : cursor + 8], order)
        if cmdsize < 8:
            break
        if cmd == LC_BUILD_VERSION and len(data) >= cursor + 16:
            minimum = packed_version(int.from_bytes(data[cursor + 12 : cursor + 16], order))
        elif cmd == LC_VERSION_MIN_MACOSX and len(data) >= cursor + 12:
            minimum = packed_version(int.from_bytes(data[cursor + 8 : cursor + 12], order))
        cursor += cmdsize
    return minimum


def version_tuple(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


def minimum_os(path: Path) -> str | None:
    """Highest minimum macOS version across a thin or universal Mach-O."""
    if not is_macho(path):
        return None
    try:
        data = path.read_bytes()
    except OSError:
        return None
    if len(data) < 8:
        return None
    minimums: list[str] = []
    if data[:4] in FAT_MAGICS:
        wide = data[:4] == b"\xca\xfe\xba\xbf"
        count = int.from_bytes(data[4:8], "big")
        entry_size = 32 if wide else 20
        cursor = 8
        for _ in range(count):
            if len(data) < cursor + entry_size:
                break
            offset = int.from_bytes(data[cursor + 8 : cursor + (16 if wide else 12)], "big")
            value = thin_minimum_os(data, offset)
            if value:
                minimums.append(value)
            cursor += entry_size
    else:
        value = thin_minimum_os(data, 0)
        if value:
            minimums.append(value)
    return max(minimums, key=version_tuple) if minimums else None


def host_arch() -> str:
    machine = platform.machine().lower()
    if machine in {"arm64", "aarch64"}:
        return "aarch64"
    if machine in {"x86_64", "amd64"}:
        return "x86_64"
    raise ValueError(f"unsupported host architecture {machine!r}")


def native_architectures(path: Path) -> set[str]:
    """Architectures in a Mach-O or PE file, using only host tools and headers."""
    if sys.platform == "darwin":
        result = subprocess.run(["lipo", "-archs", str(path)], capture_output=True, text=True)
        if result.returncode != 0:
            return set()
        names = {"arm64": "aarch64", "arm64e": "aarch64", "x86_64": "x86_64"}
        return {names[item] for item in result.stdout.split() if item in names}
    try:
        data = path.read_bytes()
    except OSError:
        return set()
    if data[:2] != b"MZ" or len(data) < 0x40:
        return set()
    offset = int.from_bytes(data[0x3C:0x40], "little")
    if len(data) < offset + 6 or data[offset : offset + 4] != b"PE\0\0":
        return set()
    machine = int.from_bytes(data[offset + 4 : offset + 6], "little")
    name = {0x8664: "x86_64", 0xAA64: "aarch64"}.get(machine)
    return {name} if name else set()
