import importlib
import multiprocessing
import sys
import threading

MODEL_RUNTIME_MODULES = frozenset(
    {"numpy", "torch", "onnxruntime", "PIL", "yt_dlp", "faster_whisper", "llama_cpp"}
)


def import_engine():
    sys.modules.pop("transly_engine", None)
    return importlib.import_module("transly_engine")


def test_import_does_not_start_threads_or_child_processes():
    import_engine()

    assert [thread.name for thread in threading.enumerate()] == ["MainThread"]
    assert multiprocessing.active_children() == []


def test_import_does_not_load_model_runtimes():
    import_engine()

    loaded = MODEL_RUNTIME_MODULES & set(sys.modules)
    assert loaded == set(), f"importing transly_engine loaded {sorted(loaded)}"
