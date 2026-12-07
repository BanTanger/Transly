"""Optional single-cue polish.

Polish is a separate, opt-in operation: it rewrites only one finalized cue's
translation, never merges cues, never creates or splits a cue, and never changes
times or the source tag. A failed polish keeps the original text instead of
triggering a whole-document merge (docs/design/22-hardsub-ocr.md §5).
"""

from __future__ import annotations

from collections.abc import Callable

__all__ = ["PolishModel", "polish_cue"]

# ``(cue_text, before, after) -> polished_text``. The model returns only text;
# times, line counts and source markers stay in the caller's hands.
PolishModel = Callable[[str, str, str], str]


def polish_cue(
    cue_text: str,
    *,
    before: str,
    after: str,
    model: PolishModel,
) -> str:
    """Polish one cue's translation; return the original on any failure.

    ``before``/``after`` are the neighbouring cue texts for context and are
    never emitted; only the single ``cue_text`` is rewritten.
    """

    if not cue_text:
        return cue_text
    try:
        polished = model(cue_text, before, after)
    except Exception:
        return cue_text
    if not isinstance(polished, str) or not polished.strip():
        return cue_text
    return polished
