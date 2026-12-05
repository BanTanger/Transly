"""Scanned-page OCR bridge to the T13 OCR capability.

Scanned and mixed pages carry raster ink with no text layer. This module runs
the T13 OCR pipeline on the rendered page image and converts its normalized
blocks into PDF text blocks with ``pdf:page:<n>:ocr:<m>`` locators. Real weights
resolve from the runtime-granted model assets; a missing weight is the PDF
``MissingModelError`` pause, never an empty success. The synthetic detector seam
runs only under an explicit fixture path supplied by the test harness.
"""

from __future__ import annotations

from pathlib import Path

from transly_engine.ocr import (
    DependencyError as OcrDependencyError,
    MissingModelError as OcrMissingModelError,
    resolve_model_assets,
    run_ocr,
)

from .errors import DependencyError, MissingModelError
from .types import PdfTextBlock

__all__ = ["run_page_ocr"]


def run_page_ocr(
    rendered_image: Path,
    *,
    page_index: int,
    model_assets_root: Path,
    fixture_path: Path | None,
) -> tuple[PdfTextBlock, ...]:
    """Run OCR on one rendered page and return PDF text blocks.

    With ``fixture_path`` the synthetic detector produces deterministic text for
    the test seam. Without it the real OCR weights resolve from
    ``model_assets_root``; a missing weight raises the PDF ``MissingModelError``
    (the classified pause) so a scanned page can never report an empty success.
    """

    try:
        if fixture_path is not None:
            result = run_ocr(
                rendered_image,
                model_assets=resolve_model_assets(Path(".")),
                fixture_path=fixture_path,
            )
        else:
            result = run_ocr(
                rendered_image,
                model_assets=resolve_model_assets(model_assets_root),
                fixture_path=None,
            )
    except OcrMissingModelError as error:
        raise MissingModelError(error.model_id) from error
    except OcrDependencyError as error:
        raise DependencyError(error.dependency) from error

    blocks: list[PdfTextBlock] = []
    for ordinal, block in enumerate(result.blocks):
        blocks.append(
            PdfTextBlock(
                source_text=block.source_text,
                polygon=block.polygon,
                bbox=block.bbox,
                writing_mode=block.writing_mode,
                locator=f"pdf:page:{page_index}:ocr:{ordinal}",
                page_index=page_index,
                confidence=block.confidence,
                container_path=(page_index, 0, 0, ordinal),
            )
        )
    return tuple(blocks)
