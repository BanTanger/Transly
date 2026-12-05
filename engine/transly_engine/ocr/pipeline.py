"""OCR pipeline orchestration: detect, recognize, normalize, order.

The pipeline owns the order of operations and every classification decision; the
individual modules stay pure. A missing model is a pause (``MissingModelError``);
a missing inference runtime is a ``DependencyError``; low confidence or empty
recognition is a warning that keeps the original image, never a fabricated
translation. Duplicate locators are a classified ``DuplicateLocatorError``, never
silently re-attached to a different bubble.
"""

from __future__ import annotations

from pathlib import Path

from .detect import DetectorOutput, build_detector
from .errors import DuplicateLocatorError, MissingModelError
from .geometry import bbox_of
from .locator import durable_source_locator, origin_key
from .model_assets import ModelAssets
from .ordering import order_comic_blocks
from .recognize import build_recognizer
from .types import OcrBlock, OcrPageResult
from .warnings import LOW_CONFIDENCE_THRESHOLD, empty_result, low_confidence
from .writing import classify_writing_mode

__all__ = [
    "OcrRun",
    "run_detect_text",
    "run_ocr",
]


class OcrRun:
    """One configured OCR pipeline."""

    def __init__(
        self,
        model_assets: ModelAssets,
        *,
        fixture_path: Path | None = None,
    ) -> None:
        self._assets = model_assets
        self._fixture_path = fixture_path

    def detect(self, image_path: Path) -> DetectorOutput:
        return build_detector(
            self._assets, fixture_path=self._fixture_path
        ).detect(image_path)

    def recognize(self, image_path: Path, output: DetectorOutput) -> OcrPageResult:
        recognizer = build_recognizer(
            self._assets,
            fixture_path=self._fixture_path,
            source_lang=output.source_lang,
        )
        blocks: list[OcrBlock] = []
        seen_locators: set[str] = set()
        for region in output.regions:
            recognition = recognizer.recognize(image_path, region)
            bbox = bbox_of(region.polygon)
            container_path = (0, region.panel, region.bubble, region.line)
            locator = origin_key(
                durable_source_locator(
                    page_index=0,
                    panel=region.panel,
                    bubble=region.bubble,
                    line=region.line,
                )
            )
            if locator in seen_locators:
                raise DuplicateLocatorError(locator)
            seen_locators.add(locator)
            blocks.append(
                OcrBlock(
                    source_text=recognition.text,
                    polygon=region.polygon,
                    bbox=bbox,
                    writing_mode=classify_writing_mode(
                        bbox, source_lang=output.source_lang
                    ),
                    confidence=recognition.confidence,
                    locator=locator,
                    ordinal=0,
                    container_path=container_path,
                    page_index=0,
                )
            )

        warnings: list = []
        if any(block.confidence < LOW_CONFIDENCE_THRESHOLD for block in blocks):
            warnings.append(
                low_confidence(
                    sum(
                        1
                        for block in blocks
                        if block.confidence < LOW_CONFIDENCE_THRESHOLD
                    )
                )
            )
        ordered = order_comic_blocks(
            blocks, reading_direction=output.reading_direction
        )
        needs_review = ordered.needs_review
        if ordered.blocks and all(not block.source_text for block in ordered.blocks):
            warnings.append(empty_result())
            ordered = order_comic_blocks(
                (), reading_direction=output.reading_direction
            )
        return OcrPageResult(
            page_index=0,
            width=output.width,
            height=output.height,
            reading_direction=output.reading_direction,
            blocks=ordered.blocks,
            warnings=tuple(warnings),
            needs_review=needs_review,
        )


def run_detect_text(
    image_path: Path,
    *,
    model_assets: ModelAssets,
    fixture_path: Path | None = None,
) -> DetectorOutput:
    """Run detection alone, raising ``MissingModelError`` when required."""

    run = OcrRun(model_assets, fixture_path=fixture_path)
    return run.detect(image_path)


def run_ocr(
    image_path: Path,
    *,
    model_assets: ModelAssets,
    fixture_path: Path | None = None,
) -> OcrPageResult:
    """Run detection and recognition, returning normalized ordered blocks.

    Raises ``MissingModelError`` when a required weight is absent (with no
    fixture seam); otherwise returns an ``OcrPageResult`` whose warnings carry
    any low-confidence or empty observation.
    """

    run = OcrRun(model_assets, fixture_path=fixture_path)
    output = run.detect(image_path)
    return run.recognize(image_path, output)
