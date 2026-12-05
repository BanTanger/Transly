"""Real eval adapters that call the product pipelines and Rust host."""

from .base import (
    EXIT_BASELINE_MISMATCH,
    EXIT_CANCELLED,
    EXIT_EXECUTION,
    EXIT_GATE_FAILED,
    EXIT_INPUT,
    EXIT_OK,
    EXIT_REVIEW_REQUIRED,
    EvalError,
    block_network,
    unblock_network,
)
from .comic import ComicAdapter
from .pdf import PdfAdapter
from .subtitle import SubtitleAdapter
from .web import WebAdapter

ADAPTERS = {
    "subtitle": SubtitleAdapter(),
    "comic": ComicAdapter(),
    "web": WebAdapter(),
    "pdf": PdfAdapter(),
}

__all__ = [
    "ADAPTERS",
    "EXIT_BASELINE_MISMATCH",
    "EXIT_CANCELLED",
    "EXIT_EXECUTION",
    "EXIT_GATE_FAILED",
    "EXIT_INPUT",
    "EXIT_OK",
    "EXIT_REVIEW_REQUIRED",
    "ComicAdapter",
    "EvalError",
    "PdfAdapter",
    "SubtitleAdapter",
    "WebAdapter",
]
