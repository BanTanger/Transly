"""Image export writers: PNG, WebP and PDF.

PNG is the lossless default, WebP the lossy compact form, PDF the single-file
page output. Each writer produces a real file from the rendered RGB page and
returns the path it wrote; an encode failure is a classified ``ImageError``, never
a reported success without bytes on disk.
"""

from __future__ import annotations

from pathlib import Path

import numpy as np

from .errors import ImageError, UnsupportedImageError

__all__ = ["write_pdf", "write_png", "write_webp"]


def _rgb_image(array: np.ndarray) -> "object":
    from PIL import Image

    if array.ndim != 3 or array.shape[2] not in (1, 3, 4):
        raise UnsupportedImageError("export requires an RGB page array")
    return Image.fromarray(np.ascontiguousarray(array))


def write_png(image: np.ndarray, path: Path) -> Path:
    """Write one RGB page as a PNG and return the written path."""

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    _rgb_image(image).save(path, format="PNG")
    if not path.is_file() or path.stat().st_size == 0:
        raise ImageError(f"PNG export produced no bytes at {path}")
    return path


def write_webp(image: np.ndarray, path: Path, *, quality: int = 90) -> Path:
    """Write one RGB page as a WebP and return the written path."""

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    _rgb_image(image).save(path, format="WEBP", quality=quality)
    if not path.is_file() or path.stat().st_size == 0:
        raise ImageError(f"WebP export produced no bytes at {path}")
    return path


def write_pdf(pages: list[np.ndarray], path: Path) -> Path:
    """Write one or more RGB pages as a PDF and return the written path."""

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    if not pages:
        raise ImageError("PDF export requires at least one page")
    images = [_rgb_image(page).convert("RGB") for page in pages]
    first, *rest = images
    first.save(path, format="PDF", save_all=True, append_images=rest)
    if not path.is_file() or path.stat().st_size == 0:
        raise ImageError(f"PDF export produced no bytes at {path}")
    return path
