"""Optional polish: single cue only, failure keeps the original."""

from __future__ import annotations

from transly_engine.hardsub import polish_cue


def _model(result: str):
    def polish(cue: str, before: str, after: str) -> str:
        assert before == "prev" and after == "next"
        return result

    return polish


def test_polish_returns_the_model_text():
    assert polish_cue("rough", before="prev", after="next", model=_model("smooth")) == "smooth"


def test_polish_failure_keeps_the_original():
    def broken(cue: str, before: str, after: str) -> str:
        raise RuntimeError("boom")

    assert polish_cue("original", before="prev", after="next", model=broken) == "original"


def test_polish_rejects_empty_output():
    def empty(cue: str, before: str, after: str) -> str:
        return "  "

    assert polish_cue("original", before="prev", after="next", model=empty) == "original"


def test_polish_empty_cue_is_untouched():
    def unexpected(cue: str, before: str, after: str) -> str:
        raise AssertionError("must not be called")

    assert polish_cue("", before="", after="", model=unexpected) == ""
