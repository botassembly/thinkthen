"""Saved toolboxes hydrate Python question objects through shared admission."""

import json
import os
from pathlib import Path

import pytest
from api_support import isolated_environment  # noqa: F401 - shared pytest fixture.

import thinkthen as tt

pytestmark = pytest.mark.usefixtures("isolated_environment")


def test_saved_toolbox_loads_typed_questions_and_maps_names() -> None:
    root = Path(os.environ["THINKTHEN_CASES"]) / "toolbox"
    loaded = tt.Toolbox.from_json((root / "questions.json").read_text())
    assert {"ready", "topic", "names"}.issubset(loaded)
    assert len(loaded) == 9
    assert isinstance(loaded["ready"], tt.FilterQuestion)
    assert isinstance(loaded["topic"], tt.ChooseQuestion)
    assert isinstance(loaded["names"], tt.RelateQuestion)
    assert json.loads(loaded.to_json()) == json.loads(
        (root / "questions.json").read_text()
    )
    with tt.Client(backend="stub") as client:
        original = tt.ChooseQuestion(
            "Which topic?",
            choices=["billing", "shipping"],
            threshold=0.7,
            field="/body",
        )
        assert (
            client.choose(loaded.choose("topic"), {"body": "Bill"}).to_dict()
            == client.choose(original, {"body": "Bill"}).to_dict()
        )
    with pytest.raises(KeyError):
        loaded["missing"]
    assert loaded.get("missing") is None
    for malformed in json.loads((root / "malformed.json").read_text()):
        with pytest.raises(tt.UsageError) as error:
            tt.Toolbox.from_json(malformed)
        assert error.value.code == "usage.question"


def test_a_name_a_saved_file_cannot_hold_is_refused_only_when_saved() -> None:
    question = tt.DecideQuestion("Coded?")
    toolbox = tt.Toolbox({"icd:code": question})
    assert list(toolbox) == ["icd:code"]
    assert isinstance(toolbox.decide("icd:code"), tt.DecideQuestion)
    with tt.Client(backend="stub") as client:
        assert client.decide(toolbox.decide("icd:code"), "Coded.").answered
    with pytest.raises(tt.UsageError) as error:
        toolbox.to_json()
    assert error.value.code == "usage.name"
