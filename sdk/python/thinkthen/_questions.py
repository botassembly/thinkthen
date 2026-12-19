"""Immutable admitted questions and named selections."""

from __future__ import annotations

import json
import math
from collections.abc import Iterator, Mapping
from dataclasses import asdict, dataclass
from enum import Enum
from pathlib import Path
from types import MappingProxyType
from typing import (
    Any,
    Generic,
    Literal,
    TypeAlias,
    cast,
    get_args,
    get_origin,
    overload,
)

from typing_extensions import TypeForm

from ._runtime import reject, report
from ._types import (
    ChoiceInput,
    Descriptions,
    JSONValue,
    NoneOfTheAbove,
    RelationRule,
    Strings,
    Threshold,
    UsageError,
    _Label,
)

_MISSING = object()


@dataclass(frozen=True, slots=True)
class _Question:
    # The question as the core admitted and wrote it, as JSON text.
    _definition: str

    @property
    def _function(self) -> str:
        return cast(str, json.loads(self._definition)["function"])


class _LabelQuestion(_Question, Generic[_Label]):
    __slots__ = ("_members",)
    _members: Mapping[str, Enum]


def choice_values(value: object, name: str) -> tuple[object, ...]:
    if isinstance(value, type) and issubclass(value, Enum):
        return tuple(value)
    if get_origin(value) is Literal:
        return get_args(value)
    if isinstance(value, (list, tuple)):
        return tuple(value)
    raise TypeError(f"{name} must be a list, tuple, Enum or Literal choice set")


def choice_members(value: object, name: str) -> Mapping[str, Enum]:
    return MappingProxyType(
        {
            str(item.value): item
            for item in choice_values(value, name)
            if isinstance(item, Enum)
        }
    )


def annotation_members(value: object) -> Mapping[str, Mapping[str, Enum]]:
    if isinstance(value, Mapping):
        return {
            name: getattr(question, "_members", {}) for name, question in value.items()
        }
    return cast(Mapping[str, Mapping[str, Enum]], getattr(value, "_children", {}))


def _described(
    values: tuple[object, ...], descriptions: object, name: str
) -> tuple[tuple[object, ...], dict[object, object]]:
    if not isinstance(descriptions, Mapping):
        raise TypeError(f"descriptions must map each of the {name} to its meaning")
    text = {
        key.value if isinstance(key, Enum) else key: value
        for key, value in descriptions.items()
    }
    return (
        tuple(
            {"name": value, "description": text[value]} if value in text else value
            for value in values
        ),
        {key: value for key, value in text.items() if key not in values},
    )


def definition(
    function: str, question: object = None, **fields: object
) -> dict[str, Any]:
    result: dict[str, Any] = {"function": function}
    if question is not None:
        result["questions" if function == "annotate" else "question"] = question
    descriptions = fields.pop("descriptions", None)
    for name, value in fields.items():
        if value is None or value is _MISSING:
            continue
        if name in {"choices", "labels", "levels"}:
            value = tuple(
                item.value if isinstance(item, Enum) else item
                for item in choice_values(value, name)
            )
            if descriptions is not None:
                value, unmatched = _described(value, descriptions, name)
                descriptions = unmatched or None
        elif name in {"kinds", "rules"}:
            if not isinstance(value, (list, tuple)):
                raise TypeError(
                    f"{name} must be a list or tuple, not {type(value).__name__}"
                )
            value = tuple(value)
            if name == "rules":
                try:
                    value = [
                        {
                            key: item
                            for key, item in asdict(rule).items()
                            if item is not None
                        }
                        for rule in value
                    ]
                except (TypeError, ValueError):
                    reject("usage.question")
        elif name == "none_of_the_above" and isinstance(value, Mapping):
            value = dict(value)
        if name == "threshold":
            bounds = value if isinstance(value, tuple) else (value,)
            if any(isinstance(b, float) and not math.isfinite(b) for b in bounds):
                # JSON cannot carry it, so the core's refusal is asked by name.
                reject("usage.threshold", site="nonfinite_threshold")
            if isinstance(value, tuple) and len(value) == 2:
                # Python's band is a pair; the core checks every threshold.
                value = {"low": value[0], "high": value[1]}
        result[name] = value
    if descriptions is not None:
        # Preserve unconsumed keys for the engine's unknown-field diagnostic.
        result["descriptions"] = descriptions
    return result


def _admit(function: str, question: object = None, **fields: object) -> str:
    """The question as the core admits and writes it."""
    return report(
        {"operation": "question", "question": definition(function, question, **fields)}
    )


class DecideQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        question: str,
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
    ) -> None:
        """Ask yes or no; yes_means and no_means say what each answer means."""
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "decide",
                question,
                threshold=threshold,
                field=field,
                yes_means=yes_means,
                no_means=no_means,
            ),
        )


class FilterQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        question: str,
        *,
        threshold: float | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
    ) -> None:
        """Keep records answered yes; yes_means and no_means say what each means."""
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "filter",
                question,
                threshold=threshold,
                field=field,
                yes_means=yes_means,
                no_means=no_means,
            ),
        )


class ChooseQuestion(_LabelQuestion[_Label]):
    __slots__ = ()

    @overload
    def __init__(
        self,
        question: str,
        *,
        choices: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None: ...

    @overload
    def __init__(
        self,
        question: str,
        *,
        choices: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None: ...

    @overload
    def __init__(
        self: ChooseQuestion[str],
        question: str,
        *,
        choices_field: str,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
    ) -> None: ...

    def __init__(
        self,
        question: str,
        *,
        choices: ChoiceInput[_Label] | None = None,
        choices_field: str | None = None,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_members",
            choice_members(choices, "choices")
            if choices is not None
            else MappingProxyType({}),
        )
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "choose",
                question,
                choices=choices,
                choices_field=choices_field,
                none_of_the_above=none_of_the_above,
                threshold=threshold,
                field=field,
                descriptions=descriptions,
            ),
        )


class TagQuestion(_LabelQuestion[_Label]):
    __slots__ = ()

    @overload
    def __init__(
        self,
        question: str,
        *,
        labels: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None: ...

    @overload
    def __init__(
        self,
        question: str,
        *,
        labels: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None: ...

    def __init__(
        self,
        question: str,
        *,
        labels: ChoiceInput[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None:
        object.__setattr__(self, "_members", choice_members(labels, "labels"))
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "tag",
                question,
                labels=labels,
                threshold=threshold,
                field=field,
                descriptions=descriptions,
            ),
        )


class ScoreQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        question: str,
        *,
        levels: ChoiceInput[_Label],
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "score",
                question,
                levels=levels,
                field=field,
                descriptions=descriptions,
            ),
        )


class RankQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        question: str,
        *,
        levels: ChoiceInput[_Label],
        top: int | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_definition",
            _admit(
                "rank",
                question,
                levels=levels,
                top=top,
                field=field,
                descriptions=descriptions,
            ),
        )


class FindQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        question: str,
        *,
        threshold: float | None = None,
        field: str | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_definition",
            _admit("find", question, threshold=threshold, field=field),
        )


class RecognizeQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        *,
        kinds: Strings,
        threshold: float | None = None,
        field: str | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_definition",
            _admit("recognize", None, kinds=kinds, threshold=threshold, field=field),
        )


class RelateQuestion(_Question):
    __slots__ = ()

    def __init__(
        self,
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...],
        threshold: float | None = None,
        field: str | None = None,
    ) -> None:
        object.__setattr__(
            self,
            "_definition",
            _admit("relate", None, rules=rules, threshold=threshold, field=field),
        )


class AnnotateQuestion(_Question):
    __slots__ = ("_children",)
    _children: Mapping[str, Mapping[str, Enum]]

    def __init__(self, questions: AnnotationInput, *, field: str | None = None) -> None:
        if not isinstance(questions, AnnotationQuestions):
            questions = AnnotationQuestions(
                cast(Mapping[str, AnnotationQuestion], questions)
            )
        object.__setattr__(self, "_children", annotation_members(questions))
        object.__setattr__(
            self,
            "_definition",
            _admit("annotate", questions._definitions(), field=field),
        )


NonAnnotateQuestion: TypeAlias = (
    DecideQuestion
    | FilterQuestion
    | ChooseQuestion[Any]
    | TagQuestion[Any]
    | ScoreQuestion
    | RankQuestion
    | FindQuestion
    | RecognizeQuestion
    | RelateQuestion
)
AnnotationQuestion: TypeAlias = (
    DecideQuestion
    | ChooseQuestion[Any]
    | TagQuestion[Any]
    | ScoreQuestion
    | FindQuestion
    | RecognizeQuestion
    | RelateQuestion
)


class Toolbox(Mapping[str, NonAnnotateQuestion]):
    __slots__ = ("_entries", "_questions", "_saved")
    # Each question as the core admitted it, and the JSON text that saves
    # them, once written.
    _entries: dict[str, Any]
    _questions: Mapping[str, NonAnnotateQuestion]
    _saved: str | None

    def __init__(self, questions: Mapping[str, NonAnnotateQuestion]) -> None:
        try:
            definitions = {
                name: json.loads(question._definition)
                for name, question in questions.items()
            }
        except (AttributeError, TypeError):
            reject("usage.question")
        # A set is written only when saved, so a name a file cannot hold is
        # refused by to_json, not here.
        self._admit({"questions": definitions, "save": False})
        self._questions = MappingProxyType(dict(questions))

    def _admit(self, request: dict[str, object]) -> None:
        saved = json.loads(report({"operation": "toolbox", **request}))
        self._entries = saved["questions"]
        self._saved = saved.get("saved")

    @classmethod
    def from_json(cls, text: str) -> Toolbox:
        value = object.__new__(cls)
        value._admit({"saved": text})
        value._questions = MappingProxyType({})
        return value

    @classmethod
    def load(cls, path: str | Path) -> Toolbox:
        """Read a saved toolbox from a UTF-8 JSON file."""
        return cls.from_json(Path(path).read_text(encoding="utf-8"))

    def to_json(self) -> str:
        if self._saved is None:
            self._admit({"questions": self._entries})
        assert self._saved is not None
        return self._saved

    def __getitem__(self, name: str) -> NonAnnotateQuestion:
        if not isinstance(name, str):
            raise KeyError(name)
        try:
            return self.question(name)
        except UsageError as error:
            if error.code == "usage.name":
                raise KeyError(name) from error
            raise

    def __iter__(self) -> Iterator[str]:
        return iter(self._definitions())

    def __len__(self) -> int:
        return len(self._definitions())

    def _definitions(self) -> dict[str, Any]:
        return cast(dict[str, Any], json.loads(json.dumps(self._entries)))

    def question(self, name: str) -> NonAnnotateQuestion:
        return self._select(name, None)

    def _select(self, name: str, function: str | None) -> NonAnnotateQuestion:
        # The core selects, so a missing name or another function is refused
        # in its words, as in every language.
        select: dict[str, Any] = {"name": name}
        if function is not None:
            select["function"] = function
        selected = json.loads(
            report(
                {
                    "operation": "toolbox",
                    "questions": self._entries,
                    "save": False,
                    "select": select,
                }
            )
        )
        if name in self._questions:
            return self._questions[name]
        definition = selected["questions"][name]
        value = object.__new__(_CLASSES[definition["function"]])
        object.__setattr__(value, "_definition", json.dumps(definition))
        return cast(NonAnnotateQuestion, value)

    def decide(self, name: str) -> DecideQuestion:
        return cast(DecideQuestion, self._select(name, "decide"))

    def filter(self, name: str) -> FilterQuestion:
        return cast(FilterQuestion, self._select(name, "filter"))

    def choose(self, name: str) -> ChooseQuestion[Any]:
        return cast(ChooseQuestion[Any], self._select(name, "choose"))

    def tag(self, name: str) -> TagQuestion[Any]:
        return cast(TagQuestion[Any], self._select(name, "tag"))

    def score(self, name: str) -> ScoreQuestion:
        return cast(ScoreQuestion, self._select(name, "score"))

    def rank(self, name: str) -> RankQuestion:
        return cast(RankQuestion, self._select(name, "rank"))

    def find(self, name: str) -> FindQuestion:
        return cast(FindQuestion, self._select(name, "find"))

    def recognize(self, name: str) -> RecognizeQuestion:
        return cast(RecognizeQuestion, self._select(name, "recognize"))

    def relate(self, name: str) -> RelateQuestion:
        return cast(RelateQuestion, self._select(name, "relate"))


class AnnotationQuestions(Mapping[str, AnnotationQuestion]):
    __slots__ = ("_definition", "_questions")
    _definition: str

    def __init__(self, questions: Mapping[str, AnnotationQuestion]) -> None:
        try:
            copied = dict(questions)
            definitions = {
                name: json.loads(question._definition)
                for name, question in copied.items()
            }
        except (TypeError, AttributeError):
            reject("usage.question")
        self._definition = _admit("annotate", definitions)
        self._questions: Mapping[str, AnnotationQuestion] = MappingProxyType(copied)

    def _definitions(self) -> dict[str, Any]:
        return cast(dict[str, Any], json.loads(self._definition)["questions"])

    def __getitem__(self, name: str) -> AnnotationQuestion:
        return self._questions[name]

    def __iter__(self) -> Iterator[str]:
        return iter(self._questions)

    def __len__(self) -> int:
        return len(self._questions)


class Rule:
    """A fitted side-question rule; it decides or chooses as its main question does.

    ``thinkthen experiment freeze`` saves one. The core checks it when a call
    uses it, including that the client has the backend and model it was fitted for.
    """

    __slots__ = ("_rule",)

    def __init__(self, rule: Mapping[str, JSONValue]) -> None:
        self._rule = dict(rule)

    @classmethod
    def load(cls, path: str | Path) -> Rule:
        """Read a saved rule from a UTF-8 JSON file."""
        return cls(json.loads(Path(path).read_text(encoding="utf-8")))


AnnotationInput: TypeAlias = (
    AnnotationQuestions | Mapping[str, AnnotationQuestion] | Toolbox
)


_CLASSES: dict[str, type[_Question]] = {
    "decide": DecideQuestion,
    "filter": FilterQuestion,
    "choose": ChooseQuestion,
    "tag": TagQuestion,
    "score": ScoreQuestion,
    "rank": RankQuestion,
    "find": FindQuestion,
    "recognize": RecognizeQuestion,
    "relate": RelateQuestion,
    "annotate": AnnotateQuestion,
}
__all__ = [
    "AnnotateQuestion",
    "AnnotationQuestion",
    "AnnotationQuestions",
    "ChooseQuestion",
    "DecideQuestion",
    "FilterQuestion",
    "FindQuestion",
    "NonAnnotateQuestion",
    "RankQuestion",
    "RecognizeQuestion",
    "RelateQuestion",
    "Rule",
    "ScoreQuestion",
    "TagQuestion",
    "Toolbox",
]
