"""Cross-language contract tests: the same fixtures must pass in Python."""

from __future__ import annotations

import copy
import json
from pathlib import Path
from typing import Any

import pytest

from transly_engine import generated

REPO_ROOT = Path(__file__).resolve().parents[3]
CONTRACTS_DIR = REPO_ROOT / "contracts"


def _load_json(name: str) -> Any:
    return json.loads((CONTRACTS_DIR / name).read_text(encoding="utf-8"))


FIXTURES: list[dict[str, Any]] = _load_json("fixtures.json")["fixtures"]
DEFAULT_SETTINGS: dict[str, Any] = _load_json("default-settings.json")

SCHEMA_DEFS = generated.SCHEMA[generated.DEFS_KEY]


def _valid_value(contract: str) -> Any:
    for fixture in FIXTURES:
        if fixture["type"] == contract and fixture["valid"]:
            return copy.deepcopy(fixture["value"])
    raise AssertionError(f"no valid fixture for {contract}")


def _schema_enum(name: str) -> list[str]:
    node = SCHEMA_DEFS[name]
    assert isinstance(node, dict)
    values = node["enum"]
    assert isinstance(values, list) and all(isinstance(value, str) for value in values)
    return list(values)


def _settings_with_speech_bar(**overrides: Any) -> Any:
    settings = copy.deepcopy(DEFAULT_SETTINGS)
    settings["desktop"]["speech_bar"].update(overrides)
    return settings


@pytest.mark.parametrize(
    ("contract", "value", "expected_valid"),
    [pytest.param(fixture["type"], fixture["value"], fixture["valid"], id=fixture["name"]) for fixture in FIXTURES],
)
def test_shared_fixture_verdict(contract: str, value: Any, expected_valid: bool) -> None:
    assert generated.is_valid(contract, value) is expected_valid


def test_invalid_fixtures_raise_with_reasons() -> None:
    for fixture in FIXTURES:
        if fixture["valid"]:
            continue
        with pytest.raises(generated.ContractViolation) as caught:
            generated.validate(fixture["type"], fixture["value"])
        assert caught.value.errors, fixture["name"]


def test_unknown_contract_name_is_rejected() -> None:
    with pytest.raises(ValueError):
        generated.is_valid("NoSuchContract", {})


def test_default_settings_matches_designed_defaults() -> None:
    assert generated.is_valid("Settings", DEFAULT_SETTINGS)
    assert DEFAULT_SETTINGS["theme"] == "quiet"
    assert DEFAULT_SETTINGS["cloud_enabled"] is False
    assert DEFAULT_SETTINGS["history_enabled"] is True

    desktop = DEFAULT_SETTINGS["desktop"]
    assert desktop["auto_selection_enabled"] is False
    assert desktop["start_at_login"] is False
    assert desktop["audio_device_id"] is None
    assert desktop["floating_ball"] == {"enabled": False, "x": None, "y": None}
    assert desktop["shortcuts"] == {
        "launcher": "CmdOrCtrl+Shift+Space",
        "selection": "CmdOrCtrl+Shift+Y",
        "screenshot": None,
        "speech": None,
    }
    assert desktop["speech_bar"] == {
        "width_px": 720,
        "height_px": 148,
        "font_scale": 1.0,
        "opacity": 92,
        "text_color": "follow_theme",
        "position": None,
        "locked": True,
        "calibration_enabled": False,
    }


def test_settings_rejects_foreign_or_authority_fields() -> None:
    for key in ("appearance_mode", "cookies", "permanent_authorization", "config"):
        candidate = copy.deepcopy(DEFAULT_SETTINGS)
        candidate[key] = "dark" if key == "appearance_mode" else []
        assert not generated.is_valid("Settings", candidate), key


@pytest.mark.parametrize(
    ("width", "expected_valid"),
    [(359, False), (360, True), (720, True), (1200, True), (1201, False), (720.5, False)],
)
def test_speech_bar_width_range(width: Any, expected_valid: bool) -> None:
    assert generated.is_valid("Settings", _settings_with_speech_bar(width_px=width)) is expected_valid


@pytest.mark.parametrize(
    ("font_scale", "expected_valid"),
    [(0.84, False), (0.85, True), (1.0, True), (1.6, True), (1.61, False)],
)
def test_speech_bar_font_scale_range(font_scale: Any, expected_valid: bool) -> None:
    assert generated.is_valid("Settings", _settings_with_speech_bar(font_scale=font_scale)) is expected_valid


@pytest.mark.parametrize(
    ("opacity", "expected_valid"),
    [(39, False), (40, True), (92, True), (100, True), (101, False)],
)
def test_speech_bar_opacity_range(opacity: Any, expected_valid: bool) -> None:
    assert generated.is_valid("Settings", _settings_with_speech_bar(opacity=opacity)) is expected_valid


@pytest.mark.parametrize(
    ("position", "expected_valid"),
    [
        ({"x": 0.0, "y": 0.0}, True),
        ({"x": 0.5, "y": 1.0}, True),
        ({"x": -0.01, "y": 0.5}, False),
        ({"x": 0.5, "y": 1.01}, False),
        ({"x": 0.5}, False),
    ],
)
def test_speech_bar_position_geometry(position: Any, expected_valid: bool) -> None:
    assert generated.is_valid("Settings", _settings_with_speech_bar(position=position)) is expected_valid


@pytest.mark.parametrize("text_color", ["follow_theme", "white", "black", "warm_yellow"])
def test_speech_bar_text_color_accepts_closed_enum(text_color: str) -> None:
    assert generated.is_valid("Settings", _settings_with_speech_bar(text_color=text_color))


def test_speech_bar_rejects_unknown_text_color() -> None:
    assert not generated.is_valid("Settings", _settings_with_speech_bar(text_color="red"))


@pytest.mark.parametrize("theme", ["quiet", "liquid", "paper", "swiss", "terminal", "bento"])
def test_theme_accepts_six_data_theme_ids(theme: str) -> None:
    candidate = copy.deepcopy(DEFAULT_SETTINGS)
    candidate["theme"] = theme
    assert generated.is_valid("Settings", candidate)


def test_theme_rejects_unknown_id() -> None:
    candidate = copy.deepcopy(DEFAULT_SETTINGS)
    candidate["theme"] = "night"
    assert not generated.is_valid("Settings", candidate)


@pytest.mark.parametrize("pipeline", sorted(generated.rules.STAGE_PATHS))
def test_every_registered_stage_path_is_accepted(pipeline: str) -> None:
    for stages in generated.rules.STAGE_PATHS[pipeline]:
        assert generated.is_valid("StagePath", {"pipeline": pipeline, "stages": list(stages)})


@pytest.mark.parametrize("pipeline", sorted(generated.rules.STAGE_PATHS))
def test_stage_path_rejects_missing_duplicate_and_unknown_stage(pipeline: str) -> None:
    path = generated.rules.STAGE_PATHS[pipeline][0]
    missing = path[: len(path) // 2] + path[len(path) // 2 + 1 :]
    duplicate = path[:2] + path[1:]
    unknown = path[:-1] + ("load_model",)
    for candidate in (missing, duplicate, unknown):
        assert tuple(candidate) not in generated.rules.STAGE_PATHS[pipeline]
        assert not generated.is_valid("StagePath", {"pipeline": pipeline, "stages": list(candidate)})


def test_stage_path_rejects_foreign_pipeline_path() -> None:
    pipelines = sorted(generated.rules.STAGE_PATHS)
    assert len(pipelines) >= 2
    first, second = pipelines[0], pipelines[1]
    foreign = generated.rules.STAGE_PATHS[second][0]
    assert not generated.is_valid("StagePath", {"pipeline": first, "stages": list(foreign)})
    assert not generated.is_valid("StagePath", {"pipeline": "subtitle_extra", "stages": list(foreign)})


def test_every_job_state_pair_matches_declared_transitions() -> None:
    states = _schema_enum("JobState")
    legal = set(generated.rules.STATE_TRANSITIONS)
    for source_state in states:
        for target_state in states:
            expected = (source_state, target_state) in legal
            actual = generated.is_valid("StateTransition", {"from": source_state, "to": target_state})
            assert actual is expected, (source_state, target_state)


def test_job_error_domain_semantics() -> None:
    base = copy.deepcopy(_valid_value("JobError"))
    assert isinstance(base, dict)
    null_error = {**base, "domain": None, "domain_code": None}
    assert generated.is_valid("JobError", null_error)

    video_link_codes = _schema_enum("VideoLinkError")
    video_error = {**null_error, "domain": "video_link", "domain_code": video_link_codes[0]}
    assert generated.is_valid("JobError", video_error)

    assert not generated.is_valid("JobError", {**null_error, "domain": "video_link", "domain_code": None})
    assert not generated.is_valid("JobError", {**null_error, "domain": None, "domain_code": video_link_codes[0]})
    assert not generated.is_valid("JobError", {**video_error, "domain_code": "VL_ENGINE_CRASHED"})
    assert not generated.is_valid("JobError", {**null_error, "domain_code": "VL_TIMEOUT"})
    assert not generated.is_valid("JobError", {**null_error, "code": "ENGINE_NOT_READY"})
    assert not generated.is_valid("JobError", {**null_error, "code": "SOMETHING_ELSE"})

    # A web-link rejection pairs with its own closed family and never with the
    # video-link one.
    web_link_codes = _schema_enum("WebLinkError")
    web_error = {**null_error, "domain": "web_link", "domain_code": web_link_codes[0]}
    assert generated.is_valid("JobError", web_error)
    assert not generated.is_valid("JobError", {**null_error, "domain": "web_link", "domain_code": None})
    assert not generated.is_valid("JobError", {**web_error, "domain_code": "VL_TIMEOUT"})
    assert not generated.is_valid("JobError", {**video_error, "domain": "web_link"})
