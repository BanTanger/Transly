"""Route wiring: the subtitle capability is reached through the fixed registry.

These tests use the real dispatcher and the real builtin registry. They never
call the parser or the candidate builder directly to claim a route works: the
route key, the subtype mapping and the handler are all exercised together.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import types

import pytest

from transly_engine.generated import validate
from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import CapabilityUnavailable
from transly_engine.subtitle import SubtitleError


@dataclass
class Context:
    stage: str
    payload: dict
    input_refs: tuple
    options: dict


def subtitle_context(source_text: str, *, output_format: str = "srt") -> Context:
    return Context(
        stage="segment",
        payload={"source_text": source_text, "source_lang": "ja"},
        input_refs=({"type": "asset", "asset_id": "019ba100-0000-7000-8000-000000000001"},),
        options={"output_format": output_format, "bilingual": False},
    )


def capture_context(source_text: str) -> Context:
    return Context(
        stage="segment",
        payload={"source_text": source_text, "source_lang": "en"},
        input_refs=({"type": "capture", "capture_token": "selection-1"},),
        options={"output_format": "none"},
    )


def test_builtin_registry_advertises_the_subtitle_segment_route() -> None:
    registry = load_builtin_registry()

    route = registry.resolve(
        pipeline="subtitle",
        stage="segment",
        input_subtype="cue",
        output_format="none",
    )
    assert route is not None
    assert route.handler.__name__ == "segment"
    assert route.handler.__module__.endswith("registrations.subtitle")


def test_subtitle_job_resolves_to_the_subtitle_handler(fixtures: Path) -> None:
    dispatcher = build_dispatcher()
    text = (fixtures / "sample.srt").read_text(encoding="utf-8")

    output = dispatcher.dispatch(subtitle_context(text))

    validate("SegmentOutput", output)
    locators = [segment["origin_locator"] for segment in output["segments"]]
    assert locators == [
        "subtitle:v1:srt:srt:c1:1200-3400:s0",
        "subtitle:v1:srt:srt:c2:3600-6100:s0",
        "subtitle:v1:srt:srt:c2:3600-6100:s1",
        "subtitle:v1:srt:srt:c3:6300-8000:s0",
    ]
    assert [segment["source_text"] for segment in output["segments"]] == [
        "明日起きます。",
        "今日は晴れです。",
        "散歩に行きます。",
        "いい天気ですね。",
    ]


def test_text_job_still_resolves_to_the_capture_handler() -> None:
    dispatcher = build_dispatcher()

    output = dispatcher.dispatch(capture_context("Hello. World."))

    assert [segment["source_text"] for segment in output["segments"]] == ["Hello.", "World."]
    assert [segment["origin_locator"] for segment in output["segments"]] == [
        "text:0-6",
        "text:7-13",
    ]


def test_retranslation_addresses_the_same_source_cues(fixtures: Path) -> None:
    dispatcher = build_dispatcher()
    text = (fixtures / "sample.vtt").read_text(encoding="utf-8")

    first = dispatcher.dispatch(subtitle_context(text, output_format="srt"))
    second = dispatcher.dispatch(subtitle_context(text, output_format="ass"))

    assert first == second


def test_every_supported_platform_format_routes(fixtures: Path) -> None:
    dispatcher = build_dispatcher()
    for name in (
        "sample.srt",
        "sample.ass",
        "sample.vtt",
        "sample.json3",
        "sample.srv3",
        "sample.ttml",
        "container-track.vtt",
    ):
        output = dispatcher.dispatch(
            subtitle_context((fixtures / name).read_text(encoding="utf-8"))
        )
        assert output["segments"], name


def test_undelivered_subtitle_stages_are_not_served(fixtures: Path) -> None:
    dispatcher = build_dispatcher()
    text = (fixtures / "sample.srt").read_text(encoding="utf-8")
    for stage in ("parse_subtitle", "reflow_subtitles", "export", "cleanup"):
        context = subtitle_context(text)
        context.stage = stage
        with pytest.raises(CapabilityUnavailable):
            dispatcher.dispatch(context)


def test_a_bad_document_never_becomes_an_empty_success(fixtures: Path) -> None:
    dispatcher = build_dispatcher()
    text = (fixtures / "invalid-time.srt").read_text(encoding="utf-8")

    with pytest.raises(SubtitleError):
        dispatcher.dispatch(subtitle_context(text))


def test_duplicate_and_missing_handlers_are_rejected() -> None:
    def handler(context):
        return {"segments": []}

    duplicate = types.ModuleType("duplicate")
    duplicate.ROUTES = (
        Route(pipeline="subtitle", stage="segment", input_subtype="cue", output_format="none", handler=handler),
        Route(pipeline="subtitle", stage="segment", input_subtype="cue", output_format="none", handler=handler),
    )
    setattr(duplicate, "handler", handler)
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([duplicate])

    missing = types.ModuleType("missing")
    missing.ROUTES = (
        Route(pipeline="subtitle", stage="segment", input_subtype="cue", output_format="none", handler=handler),
    )
    with pytest.raises(RegistryError, match="not defined by its registration module"):
        PipelineRegistry.from_modules([missing])


def test_subtitle_route_cannot_borrow_another_pipeline_stage() -> None:
    def handler(context):
        return {"segments": []}

    module = types.ModuleType("borrowed")
    module.ROUTES = (
        Route(pipeline="subtitle", stage="vad", input_subtype="cue", output_format="none", handler=handler),
    )
    setattr(module, "handler", handler)
    with pytest.raises(RegistryError, match="not in pipeline"):
        PipelineRegistry.from_modules([module])
