"""Reuse the T26 corpus tooling: load ``build-fixtures.py`` as a module.

The corpus content (``eval/corpus/``) and its validator are T26's frozen scope;
this thin bridge only re-exports them so the T27 orchestrator and adapters can
resolve manifests without owning the corpus itself.
"""

from __future__ import annotations

import importlib.util
from pathlib import Path

EVAL_ROOT = Path(__file__).resolve().parent
TOOL = EVAL_ROOT / "tools" / "build-fixtures.py"


def load_fixtures_tool():
    spec = importlib.util.spec_from_file_location("build_fixtures", TOOL)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)  # type: ignore[union-attr]
    return module


FIXTURES = load_fixtures_tool()

__all__ = ["FIXTURES", "EVAL_ROOT", "TOOL"]
