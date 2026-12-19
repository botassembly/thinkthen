"""One eager operation supplies native records to the shared client."""

from __future__ import annotations

import json
import warnings
from abc import ABC, abstractmethod
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any, Generic, Literal, TypeVar, cast, overload

from ._client import Client, default_client
from ._questions import (
    AnnotateQuestion,
    AnnotationQuestions,
    ChooseQuestion,
    DecideQuestion,
    FilterQuestion,
    FindQuestion,
    RankQuestion,
    RecognizeQuestion,
    RelateQuestion,
    ScoreQuestion,
    TagQuestion,
    Toolbox,
)
from ._routines import ANSWER_TYPE_FUNCTION, Routine
from ._runtime import Cancel, normalize, report
from ._types import (
    ChoiceInput,
    Distinct,
    Failed,
    FailedRowsWarning,
    NoneOfTheAbove,
    RelationRule,
    Strings,
    Threshold,
)


def annotation_definitions(question: object, rows: list[Any]) -> dict[str, Any]:
    if isinstance(question, (Toolbox, AnnotationQuestions)):
        return question._definitions()
    if isinstance(question, AnnotateQuestion):
        return dict(json.loads(question._definition)["questions"])
    if isinstance(question, Mapping):
        return AnnotationQuestions(question)._definitions()
    return {
        name: {"function": value.function.value}
        for row in rows
        if row._answer is not None
        for name, value in row._answer.items()
    }


def choice_domain(question: object) -> list[str] | None:
    definition = (
        json.loads(question._definition)
        if isinstance(question, ChooseQuestion)
        else question
    )
    if not isinstance(definition, Mapping):
        return None
    choices = definition.get("choices")
    if not choices:
        return None
    return [
        value["name"] if isinstance(value, Mapping) else str(value) for value in choices
    ]


def failure_entries(function: str, rows: list[Any]) -> list[dict[str, Any]]:
    """List each failure as plain JSON values, in input order."""
    entries: list[dict[str, Any]] = []
    for row in sorted(rows, key=lambda row: row.position):
        outcomes: list[tuple[str | None, Any]] = [(None, row)]
        if function == "annotate" and row._answer is not None:
            outcomes.extend(row._answer.items())
        entries.extend(
            {
                "position": row.position,
                "id": row.id,
                "question": question,
                "error_code": outcome.error.code,
                "error_message": outcome.error.message,
                "error_http_status": outcome.error.http_status,
            }
            for question, outcome in outcomes
            if outcome.error is not None
        )
    return entries


def failed_rows_warning(
    rows: list[Any], entries: list[dict[str, Any]]
) -> FailedRowsWarning:
    records: dict[str, set[int]] = {}
    for entry in entries:
        records.setdefault(entry["error_code"], set()).add(entry["position"])
    counts = ", ".join(f"{code} ({len(found)})" for code, found in records.items())
    positions = {entry["position"] for entry in entries}
    return FailedRowsWarning(
        f"ThinkThen returned failed records: {counts}. "
        ".thinkthen.failures() lists them.",
        tuple(records),
        tuple(
            row
            for row in sorted(rows, key=lambda row: row.position)
            if row.position in positions
        ),
    )


ANNOTATION_COLUMNS = (
    "position",
    "id",
    "function",
    "status",
    "probability",
    "source",
    "detail",
    "item",
    "error_code",
    "error_message",
    "error_http_status",
)
ANNOTATION_SUFFIXES = (
    "_status",
    "_probability",
    "_detail",
    "_error_code",
    "_error_message",
    "_error_http_status",
)


def answer_value(row: Any) -> Any:
    """Read a projected cell without applying the result's loud answer read."""
    return row._answer if row.answered else None


A = TypeVar("A")
D = TypeVar("D")
K = TypeVar("K")
F = TypeVar("F")


class ColumnMethods(ABC, Generic[A, D, K, F]):
    def __init__(self, value: Any) -> None:
        self._value = value

    @abstractmethod
    def _records(self) -> Iterable[Any]: ...
    @abstractmethod
    def _frame(self, function: str, rows: list[Any], question: object) -> D: ...
    @abstractmethod
    def _answers(self, function: str, rows: list[Any], question: object) -> A: ...
    @abstractmethod
    def _kept(self, rows: list[Any]) -> K: ...
    @abstractmethod
    def _kept_pipeline(self, function: str, rows: list[Any]) -> D: ...
    @abstractmethod
    def _read_failures(self) -> list[dict[str, Any]]: ...
    @abstractmethod
    def _write_failures(self, value: Any, entries: list[dict[str, Any]]) -> None: ...
    @abstractmethod
    def _failure_frame(self, entries: list[dict[str, Any]]) -> F: ...

    def failures(self) -> F:
        """List the failures of an ``errors="coerce"`` result, one row each.

        Columns are ``position`` in the call's input, ``id``, ``question`` (the
        annotate question, otherwise missing), ``error_code``, ``error_message``
        and ``error_http_status``. A result with no failure gives zero rows, and so
        does an object that lost the list, such as a new Polars object, so call this
        on the object the call returned.
        """
        return self._failure_frame(self._read_failures())

    def _columns(self) -> list[str]:
        return list(ANNOTATION_COLUMNS)

    def _missing(self, value: object) -> bool:
        return False

    def _call(
        self,
        function: str,
        question: object,
        *,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool = False,
        errors: Literal["raise", "coerce"] = "raise",
        **options: Any,
    ) -> A | D | K:
        if errors not in {"raise", "coerce"}:
            raise ValueError('errors must be "raise" or "coerce"')
        if function == "annotate":
            admitted = (
                question
                if isinstance(question, AnnotateQuestion)
                else AnnotateQuestion(cast(Any, question))
            )
            report(
                {
                    "operation": "question",
                    "question": json.loads(admitted._definition),
                    "columns": self._columns(),
                    "suffixes": list(ANNOTATION_SUFFIXES),
                }
            )
        selected = default_client() if client is None else client
        with selected._rows(
            function,
            question,
            list(self._records()),
            lambda value: normalize(value, self._missing),
            name=name,
            cancel=cancel,
            **options,
        ) as stream:
            rows = sorted(stream.to_list(), key=lambda row: row.position)
            if function == "choose":
                question = stream._question
        if (not details or function == "filter") and (
            errors == "raise" or function == "filter"
        ):
            try:
                for row in rows:
                    row.raise_if_failed()
            except Failed as error:
                cast(Any, error).outcomes = self._frame(function, rows, question)
                raise
        result: A | D | K
        if details:
            result = self._frame(function, rows, question)
        elif function == "filter":
            result = self._kept(rows)
        else:
            result = self._answers(function, rows, question)
        entries = failure_entries(function, rows)
        self._write_failures(result, entries)
        # Outcome details already show each status, so only plain results warn.
        if entries and not details:
            # The caller sits above this method and the public function method.
            warnings.warn(failed_rows_warning(rows, entries), stacklevel=3)
        return result

    def run(
        self,
        routine: Routine | str | Path,
        *,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        routines_dir: str | Path | None = None,
        client: Client | None = None,
        cancel: Cancel | None = None,
        details: bool = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> Any:
        """Run an admitted Tier 1 routine across this Series or DataFrame."""
        if errors not in {"raise", "coerce"}:
            raise ValueError('errors must be "raise" or "coerce"')
        loaded = (
            routine
            if isinstance(routine, Routine)
            else Routine.load(routine, routines_dir=routines_dir)
        )
        with loaded.run_stream(
            list(self._records()),
            field=field,
            distinct=distinct,
            max_asks_per_record=max_asks_per_record,
            cancel=cancel,
            client=client,
            convert=lambda value: normalize(value, self._missing),
        ) as stream:
            rows = sorted(stream.to_list(), key=lambda row: row.position)
        is_pure_filter = (
            loaded.row_cardinality == "filter"
            and loaded.answer_type == "boolean"
            and not loaded.supports_unsure
        )
        function = (
            rows[0].function.value
            if rows
            else "filter"
            if is_pure_filter
            else ANSWER_TYPE_FUNCTION.get(loaded.answer_type, "decide")
        )
        if not details and errors == "raise":
            try:
                for row in rows:
                    row.raise_if_failed()
            except Failed as error:
                cast(Any, error).outcomes = self._frame(function, rows, None)
                raise
        result: Any
        if details:
            result = self._frame(function, rows, None)
        elif loaded.row_cardinality == "filter":
            if is_pure_filter:
                result = self._kept(rows)
            else:
                surviving = [row for row in rows if not row.failed]
                result = self._kept_pipeline(function, surviving)
        else:
            result = self._answers(function, rows, None)
        entries = failure_entries(function, rows)
        self._write_failures(result, entries)
        if entries and not details:
            warnings.warn(failed_rows_warning(rows, entries), stacklevel=2)
        return result

    @overload
    def decide(
        self,
        question: DecideQuestion | str,
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def decide(
        self,
        question: DecideQuestion | str,
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def decide(
        self,
        question: DecideQuestion | str,
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def decide(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("decide", question, **options)

    def filter(
        self,
        question: FilterQuestion | str,
        *,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
    ) -> K:
        """Return kept input rows, then raise if any record failed."""
        return cast(
            K,
            self._call(
                "filter",
                question,
                threshold=threshold,
                field=field,
                distinct=distinct,
                max_asks_per_record=max_asks_per_record,
                client=client,
                name=name,
                cancel=cancel,
            ),
        )

    @overload
    def choose(
        self,
        question: ChooseQuestion | str,
        *,
        choices: ChoiceInput[Any] | None = None,
        choices_field: str | None = None,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def choose(
        self,
        question: ChooseQuestion | str,
        *,
        choices: ChoiceInput[Any] | None = None,
        choices_field: str | None = None,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def choose(
        self,
        question: ChooseQuestion | str,
        *,
        choices: ChoiceInput[Any] | None = None,
        choices_field: str | None = None,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def choose(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("choose", question, **options)

    @overload
    def tag(
        self,
        question: TagQuestion | str,
        *,
        labels: ChoiceInput[Any] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def tag(
        self,
        question: TagQuestion | str,
        *,
        labels: ChoiceInput[Any] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def tag(
        self,
        question: TagQuestion | str,
        *,
        labels: ChoiceInput[Any] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def tag(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("tag", question, **options)

    @overload
    def score(
        self,
        question: ScoreQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def score(
        self,
        question: ScoreQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def score(
        self,
        question: ScoreQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def score(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("score", question, **options)

    @overload
    def rank(
        self,
        question: RankQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        top: int | None = None,
        field: str | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def rank(
        self,
        question: RankQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        top: int | None = None,
        field: str | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def rank(
        self,
        question: RankQuestion | str,
        *,
        levels: ChoiceInput[Any] | None = None,
        top: int | None = None,
        field: str | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def rank(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("rank", question, **options)

    @overload
    def find(
        self,
        question: FindQuestion | str,
        *,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def find(
        self,
        question: FindQuestion | str,
        *,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def find(
        self,
        question: FindQuestion | str,
        *,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def find(self, question: Any, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("find", question, **options)

    @overload
    def recognize(
        self,
        question: RecognizeQuestion | None = None,
        *,
        kinds: Strings | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def recognize(
        self,
        question: RecognizeQuestion | None = None,
        *,
        kinds: Strings | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def recognize(
        self,
        question: RecognizeQuestion | None = None,
        *,
        kinds: Strings | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def recognize(self, question: Any = None, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("recognize", question, **options)

    @overload
    def relate(
        self,
        question: RelateQuestion | None = None,
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A: ...
    @overload
    def relate(
        self,
        question: RelateQuestion | None = None,
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def relate(
        self,
        question: RelateQuestion | None = None,
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...] | None = None,
        threshold: float | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> A | D: ...
    def relate(self, question: Any = None, **options: Any) -> A | D | K:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        return self._call("relate", question, **options)

    @overload
    def annotate(
        self,
        question: AnnotateQuestion | AnnotationQuestions | None = None,
        *,
        toolbox: AnnotationQuestions | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[False] = False,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> F: ...
    @overload
    def annotate(
        self,
        question: AnnotateQuestion | AnnotationQuestions | None = None,
        *,
        toolbox: AnnotationQuestions | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: Literal[True],
        errors: Literal["raise", "coerce"] = "raise",
    ) -> D: ...
    @overload
    def annotate(
        self,
        question: AnnotateQuestion | AnnotationQuestions | None = None,
        *,
        toolbox: AnnotationQuestions | None = None,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        client: Client | None = None,
        name: str | None = None,
        cancel: Cancel | None = None,
        details: bool,
        errors: Literal["raise", "coerce"] = "raise",
    ) -> F | D: ...
    def annotate(self, question: Any = None, **options: Any) -> F | D:
        """Return an answer column; use details=True for outcomes.

        Failed rows raise by default; errors="coerce" replaces failed answers with
        null, warns with every failed code, and failures() lists them.
        """
        toolbox = options.pop("toolbox", None)
        return cast(
            F | D,
            self._call(
                "annotate", question if question is not None else toolbox, **options
            ),
        )


__all__ = []
