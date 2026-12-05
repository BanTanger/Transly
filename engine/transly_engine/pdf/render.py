"""Page rendering with pypdfium2.

Every page renders to an upright RGB PNG at a fixed scale; the OCR stages consume
these images for scanned and mixed regions. The upright dimensions are reported
in PDF points, so the render scale is an output-only concern and never leaks into
normalized geometry.
"""

from __future__ import annotations

from pathlib import Path

from .errors import DependencyError, UnsupportedPdfError

__all__ = [
    "DEFAULT_SCALE",
    "PageGeometry",
    "read_geometry",
    "read_geometries",
    "read_page_count",
    "render_page",
    "render_pages",
]

# 2x renders at ~144 DPI for the OCR crop, matching the comic pipeline's usable
# pixel density while staying far below a full-resolution rasterization.
DEFAULT_SCALE = 2.0


def _pypdfium2():
    try:
        import pypdfium2
    except ImportError as error:  # pragma: no cover - guarded import
        raise DependencyError("pypdfium2") from error
    return pypdfium2


class PageGeometry:
    """One page's source geometry: CropBox, rotation and upright dimensions."""

    __slots__ = (
        "cropbox",
        "mediabox",
        "rotation",
        "upright_width",
        "upright_height",
    )

    def __init__(
        self,
        cropbox: tuple[float, float, float, float],
        mediabox: tuple[float, float, float, float],
        rotation: int,
        upright_width: float,
        upright_height: float,
    ) -> None:
        self.cropbox = cropbox
        self.mediabox = mediabox
        self.rotation = rotation
        self.upright_width = upright_width
        self.upright_height = upright_height


def _page_geometry(page) -> PageGeometry:
    cropbox = page.get_cropbox()
    mediabox = page.get_mediabox()
    rotation = int(page.get_rotation())
    width, height = page.get_size()
    # get_size returns the rendered (upright) dimensions: pdfium already applies
    # rotation, so a 90/270 page reports swapped width/height.
    return PageGeometry(
        cropbox=(float(cropbox[0]), float(cropbox[1]), float(cropbox[2]), float(cropbox[3])),
        mediabox=(
            float(mediabox[0]),
            float(mediabox[1]),
            float(mediabox[2]),
            float(mediabox[3]),
        ),
        rotation=rotation,
        upright_width=float(width),
        upright_height=float(height),
    )


def render_page(
    pdf_path: Path,
    page_index: int,
    output_dir: Path,
    *,
    scale: float = DEFAULT_SCALE,
) -> Path:
    """Render one page to an upright PNG and return its path.

    Raises ``UnsupportedPdfError`` for an unopenable source.
    """

    pdfium = _pypdfium2()
    try:
        document = pdfium.PdfDocument(str(pdf_path))
    except Exception as error:  # noqa: BLE001 - decode failures are classified
        raise UnsupportedPdfError(str(error)) from error
    try:
        page = document[page_index]
        bitmap = page.render(scale=scale)
        image = bitmap.to_pil().convert("RGB")
    except Exception as error:  # noqa: BLE001 - render failures are classified
        raise UnsupportedPdfError(f"page {page_index}: {error}") from error
    finally:
        document.close()
    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    path = output_dir / f"page-{page_index:04d}.png"
    image.save(path, format="PNG")
    if not path.is_file() or path.stat().st_size == 0:
        raise UnsupportedPdfError(f"render produced no bytes for page {page_index}")
    return path


def render_pages(
    pdf_path: Path,
    output_dir: Path,
    *,
    page_count: int,
    scale: float = DEFAULT_SCALE,
) -> tuple[Path, ...]:
    """Render every page in order, returning one path per page."""

    return tuple(
        render_page(pdf_path, page_index, output_dir, scale=scale)
        for page_index in range(page_count)
    )


def read_geometries(pdf_path: Path) -> tuple[PageGeometry, ...]:
    """Read every page's CropBox, rotation and upright dimensions."""

    pdfium = _pypdfium2()
    try:
        document = pdfium.PdfDocument(str(pdf_path))
    except Exception as error:  # noqa: BLE001
        raise UnsupportedPdfError(str(error)) from error
    try:
        return tuple(_page_geometry(document[index]) for index in range(len(document)))
    finally:
        document.close()


def read_page_count(pdf_path: Path) -> int:
    """The number of pages, from pdfium."""

    pdfium = _pypdfium2()
    try:
        document = pdfium.PdfDocument(str(pdf_path))
    except Exception as error:  # noqa: BLE001
        raise UnsupportedPdfError(str(error)) from error
    try:
        return len(document)
    finally:
        document.close()


def read_geometry(pdf_path: Path, page_index: int) -> PageGeometry:
    """Read one page's CropBox, rotation and upright dimensions.

    Raises ``UnsupportedPdfError`` for an unopenable source, a page beyond the
    document, or a page whose geometry cannot be decoded.
    """

    pdfium = _pypdfium2()
    try:
        document = pdfium.PdfDocument(str(pdf_path))
    except Exception as error:  # noqa: BLE001
        raise UnsupportedPdfError(str(error)) from error
    try:
        if page_index >= len(document):
            raise UnsupportedPdfError(f"page {page_index} is beyond the document")
        try:
            return _page_geometry(document[page_index])
        except Exception as error:  # noqa: BLE001 - a corrupt page is isolated
            raise UnsupportedPdfError(f"page {page_index}: {error}") from error
    finally:
        document.close()
