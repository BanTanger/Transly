"""PDF render_pages orchestration: classify, extract, normalize, assemble.

The pipeline owns the order of operations and every classification decision; the
individual modules stay pure. A page that fails to render is isolated: it is
marked ``needs_ocr`` with an ``ASSET_MISSING`` warning and contributes no blocks,
so the other pages' segments and translated pages survive instead of one bad page
revoking the whole document. A missing PDF library is a ``DependencyError``; an
unopenable source is an ``UnsupportedPdfError``. When a translation map is
supplied (the fixture seam) the pipeline also assembles the translated PDF with
pypdf, never a fake empty output.
"""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path

from .assemble import assemble_segments
from .classify import classify_page, needs_ocr
from .errors import UnsupportedPdfError
from .export import run_assemble_pdf
from .extract import extract_pages, make_text_blocks
from .render import read_geometries, render_page
from .types import (
    ASSET_MISSING,
    PageInfo,
    PdfRenderResult,
    PdfTextBlock,
    PdfWarning,
)

__all__ = ["run_render_pages"]


def _isolate_page_failure(page_index: int, geometry, error: Exception) -> PageInfo:
    """A failed page still occupies its slot, marked for OCR with a warning."""

    return PageInfo(
        page_index=page_index,
        cropbox=geometry.cropbox,
        rotation=geometry.rotation,
        upright_width=geometry.upright_width,
        upright_height=geometry.upright_height,
        page_class="scanned",
        rendered_image="",
        needs_ocr=True,
    )


def run_render_pages(
    pdf_path: Path,
    output_dir: Path,
    *,
    translations: Mapping[str, str] | None = None,
) -> PdfRenderResult:
    """Classify, extract, normalize and assemble one PDF.

    ``translations`` is a ``{locator: text}`` map used only by the fixture seam
    to produce the assembled translated PDF; the product passes ``None`` and lets
    the translate/export stages supply real translations.
    """

    geometries = read_geometries(pdf_path)
    extracted = extract_pages(pdf_path)
    if len(geometries) != len(extracted):
        raise UnsupportedPdfError("renderer and extractor disagree on the page count")

    pages: list[PageInfo] = []
    blocks: list[PdfTextBlock] = []
    warnings: list[PdfWarning] = []
    for index, (geometry, page) in enumerate(zip(geometries, extracted)):
        page_class = classify_page(has_text=page.has_text, has_image=page.has_image)
        try:
            rendered = render_page(pdf_path, index, output_dir)
        except UnsupportedPdfError as error:
            pages.append(_isolate_page_failure(index, geometry, error))
            warnings.append(
                PdfWarning(
                    ASSET_MISSING,
                    f"page {index} could not be rendered: {error.detail}",
                )
            )
            continue
        text_blocks = make_text_blocks(page.lines, index)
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
                text_blocks=text_blocks,
                needs_ocr=needs_ocr(page_class),
            )
        )

    segments = assemble_segments(tuple(blocks))
    translated_pdf: str | None = None
    if translations is not None:
        translated_pdf = str(
            run_assemble_pdf(pdf_path, tuple(pages), translations, output_dir)
        )
    return PdfRenderResult(
        pages=tuple(pages),
        segments=segments,
        warnings=tuple(warnings),
        translated_pdf=translated_pdf,
    )
