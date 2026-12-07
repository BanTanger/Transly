"""Lazy pipeline registry discovery and classified unavailability."""

from __future__ import annotations

import sys
import types

import pytest

import transly_engine.protocol.server as server_module
from support import Harness, hello_frame, id7, run_frame, shutdown_frame
from transly_engine.protocol import dispatch as dispatch_module
from transly_engine.protocol.dispatch import (
    CapabilityUnavailable,
    UnavailableDispatcher,
    resolve_default_dispatcher,
)


def test_default_without_registry_is_classified_unavailable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """T10 delivered the registry, so absence must be simulated.

    The contract is unchanged: a build without the pipeline package answers
    `CapabilityUnavailable` instead of pretending the unit succeeded.
    """

    def _absent(name: str) -> types.ModuleType:
        raise ModuleNotFoundError(f"No module named {name!r}", name=name)

    monkeypatch.setattr(dispatch_module.importlib, "import_module", _absent)
    dispatcher = resolve_default_dispatcher()
    assert isinstance(dispatcher, UnavailableDispatcher)
    with pytest.raises(CapabilityUnavailable):
        dispatcher.dispatch(None)


def test_present_registry_is_imported_lazily(monkeypatch: pytest.MonkeyPatch) -> None:
    class FakeDispatcher:
        def dispatch(self, context: object) -> dict[str, object]:
            return {}

    module = types.ModuleType("transly_engine.pipelines.dispatch")
    module.build_dispatcher = FakeDispatcher  # type: ignore[attr-defined]
    package = types.ModuleType("transly_engine.pipelines")
    package.__path__ = []  # type: ignore[attr-defined]
    package.dispatch = module  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "transly_engine.pipelines", package)
    monkeypatch.setitem(sys.modules, "transly_engine.pipelines.dispatch", module)
    dispatcher = resolve_default_dispatcher()
    assert isinstance(dispatcher, FakeDispatcher)


def test_missing_dependency_propagates_instead_of_pretending_absence(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def _raise(_name: str) -> types.ModuleType:
        raise ModuleNotFoundError("No module named 'numpy'", name="numpy")

    monkeypatch.setattr(dispatch_module.importlib, "import_module", _raise)
    with pytest.raises(ModuleNotFoundError):
        resolve_default_dispatcher()


def test_server_does_not_resolve_registry_during_hello(monkeypatch: pytest.MonkeyPatch) -> None:
    calls: list[bool] = []

    class FakeDispatcher:
        def dispatch(self, context: object) -> dict[str, object]:
            return {"segments": [{"segment_id": id7(11), "text": "x"}]}

    def _resolve() -> FakeDispatcher:
        calls.append(True)
        return FakeDispatcher()

    monkeypatch.setattr(server_module, "resolve_default_dispatcher", _resolve)
    harness = Harness().start()
    try:
        harness.send(hello_frame(generation=3))
        assert harness.read()["result"] == {"state": "ready"}
        assert calls == []
        harness.send(run_frame(generation=3))
        assert harness.read(2.0)["kind"] == "response"
        assert calls == [True]
        harness.send(shutdown_frame(generation=3))
        assert harness.read(2.0)["result"] == {"accepted": True}
        assert harness.join()
    finally:
        harness.close()
