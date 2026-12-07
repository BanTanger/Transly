"""Font resolution, metrics and the license record.

Typesetting needs a font with full CJK coverage; a missing glyph is tofu and
must be reported, never silently dropped. This module splits the two concerns:

- ``FontFamily`` is a metrics + render protocol. ``SyntheticCjkFont`` is the
  deterministic, fixed-metric family used by the layout and QA tests; it models
  full-width CJK (1.0 em), half-width ASCII (0.5 em) and a configurable coverage
  set so a missing glyph is a reproducible, locatable event.
- ``TruetypeFont`` wraps a real TTF resolved from the font directory. The bundled
  font is documented under ``assets/fonts/`` with its SIL OFL-1.1 license record;
  the binary is not redistributed here, so real glyph rendering is NOT VERIFIED.

The license record is a plain text file plus a manifest describing the
recommended fonts (Source Han Sans / Serif, OFL-1.1), so the product can surface
the attribution the OFL requires.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from .errors import FontError

__all__ = [
    "CJK_COVERAGE",
    "FontFamily",
    "SyntheticCjkFont",
    "TruetypeFont",
    "font_license_record",
    "resolve_font",
]

# Full-width CJK + CJK punctuation + fullwidth forms + halfwidth kana. The
# synthetic font covers these by default; anything outside is a missing glyph.
# The set includes every character the deterministic fixtures and tests render,
# so the test-only font draws real ink instead of tofu.
CJK_COVERAGE = frozenset(
    "日本語简体繁體中文한국어中文標點，。、「」『』（）．：；！？ー々ぁぃぅぇぉ"
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
    "、。，．：；！？・ー「」『』（）【】《》〈〉〔〕［］｛｝,.!?;:'\"()[]"
    "你好世界这是很长的一段译文用来验证溢出与诊断再见一二三欢迎短"
)

LICENSE_FILE_NAME = "OFL-1.1.txt"
MANIFEST_FILE_NAME = "MANIFEST.json"

_LINE_HEIGHT_RATIO = 1.2


class FontFamily(Protocol):
    """Metrics and rendering for one typesetting run."""

    def glyph_advance(self, char: str, size: int) -> float:
        """Advance width of one scalar at ``size`` (pixels)."""

    def line_height(self, size: int) -> float:
        """Baseline-to-baseline line spacing at ``size`` (pixels)."""

    def has_glyph(self, char: str) -> bool:
        """False when the font would render tofu for ``char``."""

    def render_text(self, text: str, size: int) -> "object":
        """Render a line (or column) of text to a PIL image."""


@dataclass(frozen=True, slots=True)
class SyntheticCjkFont:
    """Deterministic full-width metrics with a fixed coverage set."""

    coverage: frozenset[str] = CJK_COVERAGE

    def glyph_advance(self, char: str, size: int) -> float:
        return float(size) if _is_fullwidth(char) else float(size) * 0.5

    def line_height(self, size: int) -> float:
        return float(size) * _LINE_HEIGHT_RATIO

    def has_glyph(self, char: str) -> bool:
        return char in self.coverage

    def render_text(self, text: str, size: int) -> "object":
        from PIL import Image

        width = max(1, int(round(sum(self.glyph_advance(c, size) for c in text))))
        height = max(1, int(round(self.line_height(size))))
        image = Image.new("L", (width, height), 0)
        x = 0
        for char in text:
            advance = int(round(self.glyph_advance(char, size)))
            if self.has_glyph(char):
                for row in range(int(size * 0.8), int(size * 0.9)):
                    for col in range(max(1, advance - 1)):
                        if 0 <= col + x < width and 0 <= row < height:
                            image.putpixel((col + x, row), 255)
            x += advance
        return image


def _is_fullwidth(char: str) -> bool:
    code = ord(char)
    return (
        0x1100 <= code <= 0x115F
        or 0x2E80 <= code <= 0x303E
        or 0x3041 <= code <= 0x33FF
        or 0x3400 <= code <= 0x4DBF
        or 0x4E00 <= code <= 0x9FFF
        or 0xF900 <= code <= 0xFAFF
        or 0xFE30 <= code <= 0xFE4F
        or 0xFF00 <= code <= 0xFF60
        or 0xFFE0 <= code <= 0xFFE6
    )


class TruetypeFont:
    """A real font resolved from the font directory (NOT VERIFIED for the bundle).

    A ``.ttc`` collection carries several faces (for example Songti SC/TC); the
    first face may lack a character another face covers. All faces are loaded so
    ``has_glyph`` answers over the union, whitespace always counts as a glyph
    (it has no ink but is a valid, renderable scalar), and rendering/metrics
    pick the face that actually carries the character.
    """

    def __init__(self, path: Path) -> None:
        from PIL import ImageFont

        try:
            self._faces = [ImageFont.truetype(str(path), 100)]
        except OSError as error:
            raise FontError(f"cannot load {path}: {error}") from error
        if path.suffix.lower() == ".ttc":
            index = 1
            while True:
                try:
                    self._faces.append(ImageFont.truetype(str(path), 100, index=index))
                except OSError:
                    break
                index += 1

    def _face(self, char: str) -> int:
        for index, face in enumerate(self._faces):
            if face.getmask(char).getbbox() is not None:
                return index
        return 0

    def glyph_advance(self, char: str, size: int) -> float:
        return self._faces[self._face(char)].font_variant(size=size).getlength(char)

    def line_height(self, size: int) -> float:
        return float(size) * _LINE_HEIGHT_RATIO

    def has_glyph(self, char: str) -> bool:
        if char.isspace():
            return True
        return any(face.getmask(char).getbbox() is not None for face in self._faces)

    def render_text(self, text: str, size: int) -> "object":
        from PIL import Image, ImageDraw

        width = int(round(sum(self.glyph_advance(char, size) for char in text)))
        height = int(round(self.line_height(size)))
        image = Image.new("L", (max(1, width), height), 0)
        draw = ImageDraw.Draw(image)
        x = 0
        for char in text:
            face = self._faces[self._face(char)].font_variant(size=size)
            draw.text((x, 0), char, fill=255, font=face)
            x += int(round(face.getlength(char)))
        return image


def bundled_font_dir() -> Path | None:
    """The directory holding a bundled CJK font, resolved from the runtime.

    Precedence: an explicit ``TRANSLY_FONT_DIR``, the packaged engine's
    ``_internal/fonts`` (staged by ``scripts/package-desktop.py``), then the
    source-tree ``assets/fonts`` for unpackaged runs. Returns ``None`` when no
    candidate directory actually holds a font binary.
    """

    import os
    import sys

    candidates: list[Path] = []
    explicit = os.environ.get("TRANSLY_FONT_DIR")
    if explicit:
        candidates.append(Path(explicit))
    internal = getattr(sys, "_MEIPASS", None)
    if internal:
        candidates.append(Path(internal) / "fonts")
    candidates.append(Path(__file__).resolve().parents[2] / "assets" / "fonts")
    for directory in candidates:
        if not directory.is_dir():
            continue
        if any(directory.glob("*.ttf")) or any(directory.glob("*.ttc")) or any(
            directory.glob("*.otf")
        ):
            return directory
    return None


def resolve_font(font_dir: Path | None, *, require_real: bool = False) -> FontFamily:
    """Resolve a font: the bundled TTF when present, else the synthetic family.

    ``require_real`` forces a real TTF and raises ``FontError`` when none is
    bundled, which is the production contract. Tests leave it off so the layout
    suite runs against the deterministic metrics font.
    """

    if font_dir is not None:
        directory = Path(font_dir)
        if directory.is_dir():
            for candidate in sorted(directory.glob("*.ttf")) + sorted(
                directory.glob("*.ttc")
            ) + sorted(directory.glob("*.otf")):
                return TruetypeFont(candidate)
    if require_real:
        raise FontError("no bundled CJK font is available")
    return SyntheticCjkFont()


def font_license_record(font_dir: Path | None) -> str | None:
    """The OFL license text for the bundled font, or ``None`` when absent."""

    if font_dir is None:
        return None
    directory = Path(font_dir)
    license_path = directory / LICENSE_FILE_NAME
    if license_path.is_file():
        return license_path.read_text(encoding="utf-8")
    return None
