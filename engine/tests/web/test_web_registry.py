"""Web registration: only the `web_link` routes, no fabricated capability."""

from __future__ import annotations

import json
import types
from dataclasses import dataclass
from pathlib import Path

import pytest

from transly_engine.pipelines.dispatch import build_dispatcher
from transly_engine.pipelines.registry import (
    PipelineRegistry,
    RegistryError,
    Route,
    load_builtin_registry,
)
from transly_engine.protocol.errors import CapabilityFailure, CapabilityUnavailable
from transly_engine.web.fixtures import configure_test_fixtures

FIXTURES = Path(__file__).parent / "fixtures"


@pytest.fixture(autouse=True)
def _reset_fixtures():
    configure_test_fixtures(None)
    yield
    configure_test_fixtures(None)


def _handler(context):
    return {}


def _route(**overrides):
    fields = {
        "pipeline": "web_link",
        "stage": "resolve_link",
        "input_subtype": "web",
        "output_format": "none",
        "handler": _handler,
    }
    fields.update(overrides)
    return Route(**fields)


def _module(name, routes):
    module = types.ModuleType(name)
    module.ROUTES = tuple(routes)
    module._handler = _handler
    return module


def test_builtin_registry_advertises_web_routes():
    registry = load_builtin_registry()
    for stage in ("resolve_link", "extract_web", "fetch_images"):
        route = registry.resolve(
            pipeline="web_link",
            stage=stage,
            input_subtype="web",
            output_format="none",
        )
        assert route is not None, f"{stage} route missing"
        assert route.handler.__name__ == stage


def test_duplicate_web_route_is_rejected():
    module = _module("duplicate-web", [_route(), _route()])
    with pytest.raises(RegistryError, match="duplicate route"):
        PipelineRegistry.from_modules([module])


def test_web_stage_outside_web_link_is_rejected():
    module = _module("bad-pipeline", [_route(pipeline="capture")])
    with pytest.raises(RegistryError, match="not in pipeline"):
        PipelineRegistry.from_modules([module])


def test_missing_manifest_is_capability_unavailable(monkeypatch, tmp_path):
    from transly_engine.pipelines.dispatch import build_dispatcher

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))

    @dataclass
    class Context:
        stage: str
        job_id: str = "job-1"

    dispatcher = build_dispatcher()
    context = Context("extract_web")
    context.payload = {}
    context.input_refs = ({"type": "web", "url": "https://article.test/"},)
    context.options = {"output_format": "none"}
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(context)


def test_login_wall_is_classified_through_dispatcher(monkeypatch, tmp_path):
    from transly_engine.pipelines.dispatch import build_dispatcher

    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    configure_test_fixtures(FIXTURES)
    (tmp_path / "web-job-1.json").write_text(
        '{"url": "https://article.test/login", "fixture": "login"}', encoding="utf-8"
    )

    @dataclass
    class Context:
        stage: str
        job_id: str = "job-1"

    dispatcher = build_dispatcher()
    context = Context("extract_web")
    context.payload = {}
    context.input_refs = ({"type": "web", "url": "https://article.test/login"},)
    context.options = {"output_format": "none"}
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(context)


def test_query_link_is_classified_not_engine_not_ready(monkeypatch, tmp_path):
    # Issue 142: a pasted link with query parameters was wrapped as a retryable
    # ENGINE_NOT_READY, so the UI said "engine not ready" and retried forever.
    # The refusal must stay classified and non-retryable.
    monkeypatch.setenv("TRANSLY_WORKSPACE", str(tmp_path))
    url = "https://public.test/remote_control.php?file=clip.mp4&acctoken=secret"
    (tmp_path / "web-job-1.json").write_text(json.dumps({"url": url}), encoding="utf-8")

    @dataclass
    class Context:
        stage: str
        job_id: str = "job-1"

    dispatcher = build_dispatcher()
    context = Context("resolve_link")
    context.payload = {}
    context.input_refs = ({"type": "web", "url": url},)
    context.options = {"output_format": "none"}
    with pytest.raises(CapabilityFailure) as exc_info:
        dispatcher.dispatch(context)
    assert exc_info.value.domain_code == "WEB_QUERY_NOT_DURABLE"
    assert exc_info.value.retryable is False
