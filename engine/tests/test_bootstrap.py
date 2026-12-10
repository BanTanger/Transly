import importlib
import json
import multiprocessing
import os
import subprocess
import sys
import threading
from pathlib import Path

MODEL_RUNTIME_MODULES = frozenset(
    {"numpy", "torch", "onnxruntime", "PIL", "yt_dlp", "faster_whisper", "llama_cpp"}
)


def import_engine():
    # Re-import to observe the side effects of the package import alone. Restore
    # the previous module object afterwards: the fresh one has no submodule
    # attributes (`transly_engine.web`, ...), and leaving it in `sys.modules`
    # breaks any later string-targeted `monkeypatch.setattr` that walks them.
    previous = sys.modules.pop("transly_engine", None)
    try:
        return importlib.import_module("transly_engine")
    finally:
        if previous is not None:
            sys.modules["transly_engine"] = previous


def test_import_does_not_start_threads_or_child_processes():
    import_engine()

    assert [thread.name for thread in threading.enumerate()] == ["MainThread"]
    assert multiprocessing.active_children() == []


def test_import_does_not_load_model_runtimes():
    # A fresh interpreter witnesses the import alone. The suite imports numpy
    # and pillow for the detector postprocess tests, so this process's
    # ``sys.modules`` no longer answers what importing the engine pulls in.
    engine_dir = Path(__file__).resolve().parents[1]
    names = sorted(MODEL_RUNTIME_MODULES)
    probe = (
        "import json, sys, transly_engine;"
        f"print(json.dumps([n for n in {names!r} if n in sys.modules]))"
    )
    completed = subprocess.run(
        [sys.executable, "-c", probe],
        cwd=str(engine_dir),
        env=dict(os.environ, PYTHONPATH=str(engine_dir)),
        capture_output=True,
        text=True,
        timeout=120,
        check=True,
    )
    loaded = json.loads(completed.stdout)
    assert loaded == [], f"importing transly_engine loaded {loaded}"
