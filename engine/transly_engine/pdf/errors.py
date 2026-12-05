"""Classified PDF-capability failures.

``MissingModelError`` is the ``MODEL_UNAVAILABLE`` pause: when a scanned page
needs OCR but the runtime-granted model assets are absent, the adapter refuses
to fabricate a recognition and the caller pauses instead of running a placeholder
OCR. ``DependencyError`` is distinct: the PDF libraries (pdfplumber, pypdfium2,
pypdf) or the OCR inference runtime are not importable. ``UnsupportedPdfError``
covers an undecodable or encrypted source. All three are classified, never an
empty success.
"""

from __future__ import annotations

__all__ = [
    "DependencyError",
    "MissingModelError",
    "PdfError",
    "UnsupportedPdfError",
]


class PdfError(Exception):
    """Base class for classified PDF-capability failures."""


class MissingModelError(PdfError):
    """A required model is absent from the runtime-granted asset directory."""

    def __init__(self, model_id: str) -> None:
        super().__init__(f"required OCR model is missing for the scanned page: {model_id}")
        self.model_id = model_id


class DependencyError(PdfError):
    """A PDF or inference dependency is not importable in this engine."""

    def __init__(self, dependency: str) -> None:
        super().__init__(f"PDF dependency is not installed: {dependency}")
        self.dependency = dependency


class UnsupportedPdfError(PdfError):
    """The source PDF cannot be opened, is encrypted or has no readable page."""

    def __init__(self, detail: str) -> None:
        super().__init__(f"unsupported PDF source: {detail}")
        self.detail = detail
