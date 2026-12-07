"""Fixed registry discovery: only delivered routes, no fabricated capability."""

from __future__ import annotations

import types
from dataclasses import dataclass

import pytest

from transly_engine.pipelines.dispatch import PipelineDispatcher, build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import CapabilityUnavailable


def handler(context):
    return {"segments": []}


def make_module(name: str, routes, *, define_handler: bool = True):
    module = types.ModuleType(name)
    module.ROUTES = tuple(routes)
    if define_handler:
        setattr(module, handler.__name__, handler)
    return module


def route(**overrides) -> Route:
    fields = {
        "pipeline": "capture",
        "stage": "segment",
        "input_subtype": "text",
        "output_format": "none",
        "handler": handler,
    }
    fields.update(overrides)
    return Route(**fields)


def test_builtin_registry_advertises_delivered_routes():
    registry = load_builtin_registry()
    assert {item.key for item in registry.routes()} == {
        ("capture", "segment", "text", "none"),
        ("capture", "detect_text", "page", "none"),
        ("capture", "ocr", "page", "none"),
        ("capture", "render_pages", "page", "none"),
        ("capture", "repair_image", "page", "none"),
        ("capture", "typeset", "page", "none"),
        ("capture", "export", "page", "png"),
        ("capture", "export", "page", "webp"),
        ("capture", "export", "page", "pdf"),
        ("subtitle", "segment", "cue", "none"),
        ("audio", "vad", "audio", "none"),
        ("audio", "transcribe", "audio", "none"),
        ("speech", "vad", "audio", "none"),
        ("speech", "transcribe", "audio", "none"),
        ("web_link", "resolve_link", "web", "none"),
        ("web_link", "extract_web", "web", "none"),
        ("web_link", "fetch_images", "web", "none"),
        ("video_link", "probe_media", "video", "none"),
        ("video_link", "select_subtitle", "video", "none"),
        ("video_link", "download_subtitle", "video", "none"),
        ("video_link", "parse_subtitle", "video", "none"),
        ("video_link", "extract_bitmap_subtitle", "video", "none"),
        ("video_link", "ocr_bitmap_subtitle", "video", "none"),
        ("video_link", "detect_region", "video", "none"),
        ("video_link", "sample_frames", "video", "none"),
        ("video_link", "ocr_hardsub", "video", "none"),
        ("video_link", "merge_cues", "video", "none"),
        ("video_link", "download_audio", "video", "none"),
        ("video_link", "extract_audio", "video", "none"),
        ("video_link", "vad", "audio", "none"),
        ("video_link", "transcribe", "audio", "none"),
        ("video_link", "cleanup", "video", "none"),
    }
    match = registry.resolve(
        pipeline="capture",
        stage="segment",
        input_subtype="text",
        output_format="none",
    )
    assert match is not None
    assert match.handler.__name__ == "segment"
    subtitle = registry.resolve(
        pipeline="subtitle",
        stage="segment",
        input_subtype="cue",
        output_format="none",
    )
    assert subtitle is not None
    assert subtitle.handler.__name__ == "segment"


def test_duplicate_route_is_rejected():
    module = make_module("duplicate", [route(), route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_unknown_pipeline_is_rejected():
    module = make_module("unknown-pipeline", [route(pipeline="photo")])
    with pytest.raises(RegistryError, match="unknown pipeline"):
        PipelineRegistry.from_modules([module])


def test_unknown_stage_is_rejected():
    module = make_module("unknown-stage", [route(stage="teleport")])
    with pytest.raises(RegistryError, match="unknown stage"):
        PipelineRegistry.from_modules([module])


def test_stage_outside_its_pipeline_is_rejected():
    module = make_module("borrowed-stage", [route(pipeline="subtitle", stage="vad")])
    with pytest.raises(RegistryError, match="not in pipeline"):
        PipelineRegistry.from_modules([module])


def test_unknown_input_subtype_is_rejected():
    module = make_module("unknown-subtype", [route(input_subtype="bubble")])
    with pytest.raises(RegistryError, match="unknown input subtype"):
        PipelineRegistry.from_modules([module])


def test_unknown_output_format_is_rejected():
    module = make_module("unknown-format", [route(output_format="docx")])
    with pytest.raises(RegistryError, match="unknown output format"):
        PipelineRegistry.from_modules([module])


def test_missing_handler_function_is_rejected():
    module = make_module(
        "missing-handler", [route(handler=handler)], define_handler=False
    )
    with pytest.raises(RegistryError, match="not defined by its registration module"):
        PipelineRegistry.from_modules([module])


def test_non_callable_handler_is_rejected():
    module = make_module("non-callable", [route(handler="segment")])
    with pytest.raises(RegistryError, match="not callable"):
        PipelineRegistry.from_modules([module])


def test_empty_registration_is_rejected():
    module = make_module("empty", [])
    with pytest.raises(RegistryError, match="declares no routes"):
        PipelineRegistry.from_modules([module])


@dataclass
class FakeContext:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict


def context(stage: str, payload: dict) -> FakeContext:
    return FakeContext(
        stage=stage,
        payload=payload,
        input_refs=({"type": "capture", "capture_token": "selection-1"},),
        options={"output_format": "none"},
    )


def test_unregistered_stage_is_capability_unavailable_not_success():
    dispatcher = build_dispatcher()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(context("ocr", {"source_text": "Hello."}))
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(context("translate", {"segments": []}))


def test_release_and_close_are_real_idempotent_callbacks():
    dispatcher = PipelineDispatcher(load_builtin_registry())
    dispatcher.release_gpu("lease-1")
    dispatcher.close()
    dispatcher.close()
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(context("segment", {"source_text": "Hello.", "source_lang": "en"}))
