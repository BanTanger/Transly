"""The shared ``component`` projection from a classified adapter fault."""

from __future__ import annotations

from transly_engine.asr.errors import DependencyError as AsrDependencyError
from transly_engine.asr.errors import MissingModelError as AsrMissingModelError
from transly_engine.ocr.errors import DependencyError as OcrDependencyError
from transly_engine.ocr.errors import MissingModelError as OcrMissingModelError
from transly_engine.protocol.components import component_of


def test_a_missing_weight_names_its_model_id() -> None:
    assert component_of(AsrMissingModelError("silero-vad-onnx")) == "silero-vad-onnx"
    assert component_of(OcrMissingModelError("comic-text-detector-onnx")) == (
        "comic-text-detector-onnx"
    )


def test_a_missing_runtime_names_its_dependency() -> None:
    assert component_of(AsrDependencyError("ffprobe")) == "ffprobe"
    assert component_of(OcrDependencyError("onnxruntime")) == "onnxruntime"


def test_an_unclassified_fault_names_no_component() -> None:
    class Undecodable(Exception):
        """The input, not an install, is wrong."""

    assert component_of(Undecodable("media is corrupt")) is None
    assert component_of(RuntimeError("boom")) is None
