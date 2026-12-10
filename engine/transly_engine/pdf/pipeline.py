"""PDF render_pages orchestration: classify, extract, normalize, assemble.

The pipeline owns the order of operations and every classification decision; the
individual modules stay pure. Any page that fails at any step — geometry read,
text extraction or rendering — is isolated: it is marked ``needs_ocr`` with an
``ASSET_MISSING`` warning and contributes no blocks, so the other pages' segments
and translated pages survive instead of one bad page revoking the whole
document. Scanned and mixed pages run the T13 OCR capability on their rendered
image and contribute OCR text blocks; with no granted model weights the OCR
adapter raises ``MissingModelError`` (the classified pause) so a scanned page can
never report an empty success. A missing PDF library is a ``DependencyError``; an
unopenable source is an ``UnsupportedPdfError``. When a translation map is
supplied (the fixture seam) the pipeline also assembles the translated PDF with
pypdf, never a fake empty output.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from pathlib import Path

from .assemble import assemble_segments
from .classify import classify_page, needs_ocr
from .errors import UnsupportedPdfError
from .export import run_assemble_pdf
from .extract import extract_page, make_text_blocks
from .ocr import run_page_ocr
from .render import read_geometry, read_page_count, render_page
from .types import (
    ASSET_MISSING,
    PageInfo,
    PdfRenderResult,
    PdfTextBlock,
    PdfWarning,
)

__all__ = ["run_render_pages"]

# A page whose geometry could not be read still occupies its slot; these zeroed
# dimensions keep the PageInfo shape closed without inventing a cropbox.
_ZERO_CROPBOX = (0.0, 0.0, 0.0, 0.0)


def _isolated_page(
    page_index: int,
    cropbox: tuple[float, float, float, float],
    rotation: int,
    upright_width: float,
    upright_height: float,
) -> PageInfo:
    """A failed page still occupies its slot, marked for OCR with a warning."""

    return PageInfo(
        page_index=page_index,
        cropbox=cropbox,
        rotation=rotation,
        upright_width=upright_width,
        upright_height=upright_height,
        page_class="scanned",
        rendered_image="",
        needs_ocr=True,
    )


def run_render_pages(
    pdf_path: Path,
    output_dir: Path,
    *,
    translations: Mapping[str, str] | None = None,
    model_assets_root: Path | None = None,
    ocr_fixture: Path | None = None,
    progress: Callable[[int, int], None] | None = None,
) -> PdfRenderResult:
    """Classify, extract, normalize and assemble one PDF.

    ``translations`` is a ``{locator: text}`` map used only by the fixture seam
    to produce the assembled translated PDF; the product passes ``None`` and lets
    the translate/export stages supply real translations. ``model_assets_root``
    names the runtime-granted model root for scanned-page OCR; ``ocr_fixture``
    switches the OCR adapter to its deterministic synthetic detector for tests.
    ``progress(completed_pages, page_count)`` is called once per page so the host
    can show how many pages are left; a skipped page still counts as handled.
    """

    page_count = read_page_count(pdf_path)
    pages: list[PageInfo] = []
    blocks: list[PdfTextBlock] = []
    warnings: list[PdfWarning] = []
    for index in range(page_count):
        if progress is not None:
            progress(index, page_count)
        try:
            geometry = read_geometry(pdf_path, index)
        except UnsupportedPdfError as error:
            pages.append(
                _isolated_page(index, _ZERO_CROPBOX, 0, 0.0, 0.0)
            )
            warnings.append(
                PdfWarning(
                    ASSET_MISSING,
                    f"page {index} geometry could not be read: {error.detail}",
                )
            )
            continue
        try:
            page = extract_page(
                pdf_path,
                index,
                geometry.mediabox,
                geometry.cropbox,
                geometry.rotation,
            )
        except UnsupportedPdfError as error:
            pages.append(
                _isolated_page(
                    index,
                    geometry.cropbox,
                    geometry.rotation,
                    geometry.upright_width,
                    geometry.upright_height,
                )
            )
            warnings.append(
                PdfWarning(
                    ASSET_MISSING,
                    f"page {index} extraction failed: {error.detail}",
                )
            )
            continue

        page_class = classify_page(has_text=page.has_text, has_image=page.has_image)
        try:
            rendered = render_page(pdf_path, index, output_dir)
        except UnsupportedPdfError as error:
            pages.append(
                _isolated_page(
                    index,
                    geometry.cropbox,
                    geometry.rotation,
                    geometry.upright_width,
                    geometry.upright_height,
                )
            )
            warnings.append(
                PdfWarning(
                    ASSET_MISSING,
                    f"page {index} could not be rendered: {error.detail}",
                )
            )
            continue

        text_blocks = list(make_text_blocks(page.lines, index))
        if needs_ocr(page_class):
            text_blocks.extend(
                run_page_ocr(
                    rendered,
                    page_index=index,
                    model_assets_root=model_assets_root or Path("."),
                    fixture_path=ocr_fixture,
                )
            )
        blocks.extend(text_blocks)
        pages.append(
            PageInfo(
                page_index=index,
                cropbox=geometry.cropbox,
                rotation=geometry.rotation,
                upright_width=geometry.upright_width,
                upright_height=geometry.upright_height,
                page_class=page_class,
                rendered_image=str(rendered),
                text_blocks=tuple(text_blocks),
                needs_ocr=needs_ocr(page_class),
            )
        )

    segments = assemble_segments(tuple(blocks))
    translated_pdf: str | None = None
    if translations is not None:
        translated_pdf = str(
            run_assemble_pdf(pdf_path, tuple(pages), translations, output_dir)
        )
    if progress is not None:
        progress(page_count, page_count)
    return PdfRenderResult(
        pages=tuple(pages),
        segments=segments,
        warnings=tuple(warnings),
        translated_pdf=translated_pdf,
    )
