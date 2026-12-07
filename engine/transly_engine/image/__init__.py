"""Image capability: color sampling, LaMa repair, CJK typeset and export.

The package erases translated text (color sampling for flat bubbles, LaMa tiles
for textured ones) with mask protection for untranslated and keyword-blocked
regions, re-renders CJK horizontal/vertical text with kinsoku and font fitting,
and writes png/webp/pdf. Real LaMa weights and a bundled CJK font are not
redistributed, so the real-inference and real-glyph paths are complete but
unverifiable in this worktree; the deterministic synthetic page and metrics-font
seams exercise the full pipeline.

The heavy modules (``numpy``, ``pillow``) are imported lazily, mirroring the OCR
capability: importing this package never loads a numerical runtime, so the
engine control plane can import the fixture gate without ``numpy`` installed.
A missing ``numpy``/``pillow`` surfaces as ``DependencyError`` at first use.
"""

from __future__ import annotations

from .errors import (
    DependencyError,
    FontError,
    ImageError,
    MissingModelError,
    UnsupportedImageError,
)
from .fonts import (
    CJK_COVERAGE,
    FontFamily,
    SyntheticCjkFont,
    TruetypeFont,
    bundled_font_dir,
    font_license_record,
    resolve_font,
)
from .qa import collect_issues
from .types import (
    ImageBlock,
    PageInput,
    QaIssue,
    RepairDecision,
    RepairResult,
    TypesetResult,
)
from .typeset import (
    KINSOKU_LINE_END,
    KINSOKU_LINE_START,
    fit_and_layout,
    wrap_horizontal,
    wrap_vertical,
)

__all__ = [
    "CJK_COVERAGE",
    "DependencyError",
    "FontError",
    "FontFamily",
    "ImageBlock",
    "ImageError",
    "KINSOKU_LINE_END",
    "KINSOKU_LINE_START",
    "LamaInpainter",
    "MissingModelError",
    "PageInput",
    "QaIssue",
    "RepairDecision",
    "RepairResult",
    "SyntheticCjkFont",
    "TruetypeFont",
    "TypesetResult",
    "UnsupportedImageError",
    "block_mask",
    "build_text_mask",
    "bundled_font_dir",
    "classify_texture",
    "collect_issues",
    "fit_and_layout",
    "font_license_record",
    "protected_locators",
    "resolve_font",
    "run_export",
    "run_repair_image",
    "run_typeset",
    "sample_background_color",
    "tile_repair",
    "wrap_horizontal",
    "wrap_vertical",
    "write_pdf",
    "write_png",
    "write_webp",
]

# Heavy (numpy/pillow) attributes load lazily so the engine control plane can
# import the fixture gate without a numerical runtime installed.
_LAZY = {
    "LamaInpainter": ("lama", "LamaInpainter"),
    "tile_repair": ("lama", "tile_repair"),
    "block_mask": ("masking", "block_mask"),
    "build_text_mask": ("masking", "build_text_mask"),
    "protected_locators": ("masking", "protected_locators"),
    "classify_texture": ("sampling", "classify_texture"),
    "sample_background_color": ("sampling", "sample_background_color"),
    "run_export": ("pipeline", "run_export"),
    "run_repair_image": ("pipeline", "run_repair_image"),
    "run_typeset": ("pipeline", "run_typeset"),
    "write_pdf": ("writers", "write_pdf"),
    "write_png": ("writers", "write_png"),
    "write_webp": ("writers", "write_webp"),
}


def __getattr__(name: str):
    import importlib

    entry = _LAZY.get(name)
    if entry is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    module_name, attribute = entry
    module = importlib.import_module(f"{__name__}.{module_name}")
    value = getattr(module, attribute)
    globals()[name] = value
    return value
