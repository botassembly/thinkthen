"""Owned clients over the shared admitted engine contract."""

from __future__ import annotations

import atexit
import json
import logging
from collections.abc import AsyncIterable, Callable, Iterable, Mapping
from dataclasses import fields
from threading import Event, RLock
from typing import Any, TypeVar, cast, overload
from weakref import WeakSet

from typing_extensions import TypeForm

from . import _native
from ._questions import (
    _MISSING,
    AnnotateQuestion,
    AnnotationInput,
    AnnotationQuestion,
    AnnotationQuestions,
    ChooseQuestion,
    DecideQuestion,
    FilterQuestion,
    FindQuestion,
    RankQuestion,
    RecognizeQuestion,
    RelateQuestion,
    Rule,
    ScoreQuestion,
    TagQuestion,
    _Question,
    annotation_members,
    choice_members,
    definition,
)
from ._routines import ANSWER_TYPE_FUNCTION, Routine
from ._runtime import (
    Cancel,
    Held,
    binding,
    call,
    encode,
    held,
    reject,
    report,
    request_text,
    single_record,
    source,
)
from ._streams import CallStream, KeptStream, RowStream
from ._types import (
    AnnotateRow,
    Backend,
    BackendInput,
    ChoiceInput,
    ChooseRow,
    ClientSettings,
    DecideRow,
    Descriptions,
    Distinct,
    FindRow,
    NoneOfTheAbove,
    RankRow,
    RecognizeRow,
    Record,
    RelateRow,
    RelationRule,
    RetryPolicy,
    ScoreRow,
    Strings,
    TagRow,
    Threshold,
    Usage,
    _Label,
)

T = TypeVar("T")
_log = logging.getLogger("thinkthen")
_log.addHandler(logging.NullHandler())


def arguments(
    function: str, collection: bool, args: tuple[Any, ...], options: dict[str, Any]
) -> tuple[Any, Any]:
    """A call's question and its records, as given by position or by name."""
    key = "records" if collection else "record"
    if function in {"recognize", "relate"} and len(args) == 1:
        return None, args[0]
    question = (
        args[0] if args else options.pop("question", options.pop("toolbox", None))
    )
    if len(args) < 2 and key not in options:
        raise TypeError(f"{key} is required")
    return question, args[1] if len(args) > 1 else options.pop(key)


class Client:
    def __init__(
        self,
        *,
        backend: BackendInput | None = None,
        url: str | None = None,
        model: str | None = None,
        api_key: str | None = None,
        batch: int | None = None,
        max_requests: int | None = None,
        retry: RetryPolicy | None = None,
        timeout: float | None = None,
        allow_shell: bool = False,
        allow_routines: bool = False,
    ) -> None:
        """Open a client.

        Without ``backend``, the library chooses one as the command does.
        """
        values: dict[str, object] = {
            "url": url,
            "model": model,
            "api_key": api_key,
            "batch": batch,
            "max_requests": max_requests,
        }
        if backend is not None:
            values["backend"] = backend
        if retry is not None:
            if not isinstance(retry, RetryPolicy):
                reject("usage.settings")
            # The core reads seconds as the caller wrote them.
            values["retry"] = {
                field.name
                if field.name == "max_retries"
                else field.name + "_seconds": value
                for field in fields(retry)
                if (value := getattr(retry, field.name)) is not None
            }
        if timeout is not None:
            if isinstance(timeout, bool) or not isinstance(timeout, (int, float)):
                reject("usage.settings")
            if retry is not None and retry.attempt_timeout is not None:
                reject("usage.settings")
            retry_values = cast(dict[str, object], values.setdefault("retry", {}))
            retry_values["attempt_timeout_seconds"] = timeout
        settings = encode(values, "usage.settings")
        self._native: _native.NativeClient | None = binding(
            lambda: _native.NativeClient(settings)
        )
        self._allow_shell = allow_shell
        self._allow_routines = allow_routines
        self._closed = Event()
        self._final_usage: Usage | None = None
        self._lock = RLock()
        self._active: WeakSet[RowStream[Any] | CallStream] = WeakSet()

    def _engine(self) -> _native.NativeClient:
        engine = self._native
        if engine is None:
            reject("usage.closed")
        return engine

    @property
    def settings(self) -> ClientSettings:
        with self._lock:
            engine = self._engine()
            value = json.loads(binding(lambda: engine.settings))
        retry = value["retry"]
        backend = value["backend"]
        return ClientSettings(
            next((known for known in Backend if known.value == backend), backend),
            value["model"],
            value["url"],
            value["batch"],
            RetryPolicy(
                retry["max_retries"],
                retry["initial_backoff_ms"] / 1000,
                retry["attempt_timeout_ms"] / 1000,
            ),
            value.get("max_requests"),
        )

    @property
    def usage(self) -> Usage:
        """Cumulative usage; a copied snapshot remains valid after close."""
        with self._lock:
            if self._final_usage is not None:
                return self._final_usage
            engine = self._engine()
            return Usage._from_json(report({"operation": "usage"}, engine))

    def __repr__(self) -> str:
        return f"Client(closed={self._native is None})"

    def __reduce__(self) -> tuple[Any, ...]:
        raise TypeError("operational clients cannot be pickled")

    def close(self) -> None:
        with self._lock:
            engine = self._native
            active = list(self._active)
            self._native = None
        if engine is None:
            self._closed.wait()
            return
        try:
            for stream in active:
                stream.cancel()
            for stream in active:
                stream.close()
            snapshot = Usage._from_json(
                report({"operation": "usage", "settled": True}, engine)
            )
            with self._lock:
                self._final_usage = snapshot
        finally:
            del engine
            self._closed.set()

    def __enter__(self) -> Client:  # noqa: PYI034 - standard library on Python 3.10.
        return self

    def __exit__(self, *exception: object) -> None:
        self.close()

    def call(
        self,
        request: Mapping[str, object],
        records: Iterable[Record] | None = None,
    ) -> CallStream:
        """Run any operation the core offers, from a request naming it.

        Each result comes back as plain JSON values. ``records`` streams more
        records after any the request carries.
        """
        return self._call(request, records)

    def _call(
        self,
        request: Mapping[str, object],
        records: Iterable[Record] | AsyncIterable[Record] | None,
        *,
        asynchronous: bool = False,
    ) -> CallStream:
        # Results are plain JSON, so a record is dropped once the call settles it.
        originals = Held()
        with self._lock:
            if asynchronous:
                # An async read sends the records itself, as the call asks.
                native = call(
                    request,
                    self._engine(),
                    allow_shell=self._allow_shell,
                    allow_routines=self._allow_routines,
                )
            else:
                inputs = None
                if records is not None:
                    inputs = source(cast(Iterable[Record], records), originals)
                native = call(
                    request,
                    self._engine(),
                    inputs,
                    allow_shell=self._allow_shell,
                    allow_routines=self._allow_routines,
                )
            originals.follow(native)
            stream = CallStream(native, originals, records if asynchronous else None)
            self._active.add(stream)
        return stream

    def _rows(
        self,
        function: str,
        question: object,
        records: Iterable[Any] | AsyncIterable[Any],
        convert: Callable[[object], object] | None = None,
        /,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
        kept: bool = False,
        asynchronous: bool = False,
        **options: Any,
    ) -> RowStream[Any]:
        shape_question = question
        members = getattr(question, "_members", {})
        domain_name = {"choose": "choices", "tag": "labels"}.get(function)
        if domain_name is not None:
            domain = options.get(domain_name, _MISSING)
            if domain is not _MISSING and domain is not None:
                members = choice_members(domain, domain_name)
        children = annotation_members(question) if function == "annotate" else {}
        given = any(
            value is not None and value is not _MISSING for value in options.values()
        )
        request: dict[str, object] = {"operation": "ask"}
        if distinct is not None:
            request["distinct"] = distinct
        if max_asks_per_record is not None:
            request["max_asks_per_record"] = max_asks_per_record
        if isinstance(question, Rule):
            # A rule's request has no place for question options.
            if given:
                reject("usage.question")
            request["rule"] = question._rule
            request["function"] = function
            if name is not None:
                request["name"] = name
        elif isinstance(question, _Question):
            if question._function != function:
                reject("usage.function")
            if given:
                reject("usage.question")
            request["question"] = json.loads(question._definition)
            request["name"] = name
        else:
            if function == "annotate":
                if isinstance(question, Mapping):
                    question = AnnotationQuestions(
                        cast(Mapping[str, AnnotationQuestion], question)
                    )
                if not isinstance(question, AnnotationQuestions):
                    raise TypeError(
                        "toolbox must be a dict of questions, a Toolbox, or AnnotationQuestions"
                    )
                question = question._definitions()
            admitted = definition(function, question, **options)
            if function == "choose":
                shape_question = admitted
            request["question"] = admitted
            request["name"] = name
        if kept:
            # A filter's kept and failed rows, in order; the failed ones are not
            # shown but held for the one error that names them.
            request["kept_and_failed"] = True
        handle = cancel if cancel is not None else Cancel()
        originals = Held()
        with self._lock:
            engine = self._engine()
            if asynchronous:
                text, carried = request_text(request, held(records, originals))
                native = binding(lambda: _native.call(text, engine))
                unsent = None if carried else records
            else:
                inputs = source(cast(Iterable[Any], records), originals, convert)
                native = call(
                    request, engine, inputs, held(records, originals, convert)
                )
                unsent = None
            stream: RowStream[Any] = RowStream(
                native,
                originals,
                len(records) if isinstance(records, (list, tuple)) else 0,
                function=function,
                question=shape_question,
                members=members,
                children=children,
                cancel=handle,
                records=unsent,
                kept=kept,
            )
            self._active.add(stream)
        handle._watch(stream.cancel)
        _log.debug("%s", function)
        return stream

    def _routine_rows(
        self,
        routine: Routine,
        records: Iterable[Any],
        convert: Callable[[object], object] | None = None,
        /,
        *,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[Any]:
        request: dict[str, object] = {
            "operation": "routine",
            "action": "run",
            "id": routine.id,
        }
        if distinct is not None:
            request["distinct"] = distinct
        if max_asks_per_record is not None:
            request["max_asks_per_record"] = max_asks_per_record
        handle = cancel if cancel is not None else Cancel()
        originals = Held()
        with self._lock:
            engine = self._engine()
            inputs = source(records, originals, convert)
            native = call(
                request,
                engine,
                inputs,
                held(records, originals, convert),
                allow_routines=True,
                routine_files=routine._routine_files,
                routine_dirs=routine._dirs,
                routine_hash=routine.routine_hash,
            )
            function = (
                "filter"
                if routine.row_cardinality == "filter"
                and routine.answer_type == "boolean"
                and not routine.supports_unsure
                else ANSWER_TYPE_FUNCTION.get(routine.answer_type, "decide")
            )
            stream: RowStream[Any] = RowStream(
                native,
                originals,
                len(records) if isinstance(records, (list, tuple)) else 0,
                function=function,
                question=None,
                cancel=handle,
            )
            self._active.add(stream)
        handle._watch(stream.cancel)
        _log.debug("routine %s", routine.id)
        return stream

    def _single(
        self, function: str, question: object, record: Record, **options: Any
    ) -> Any:
        single_record(function, record)
        with self._rows(function, question, (record,), **options) as rows:
            row = next(rows)
            for _ in rows:
                pass
            row._raise_own_failure()
            return row

    def _invoke(
        self,
        function: str,
        collection: bool,
        args: tuple[Any, ...],
        options: dict[str, Any],
    ) -> Any:
        question, records = arguments(function, collection, args, options)
        method = self._rows if collection else self._single
        return method(function, question, records, **options)

    @overload
    def decide(
        self,
        question: DecideQuestion | Rule,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> DecideRow: ...
    @overload
    def decide(
        self,
        question: str,
        record: Record,
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> DecideRow: ...
    def decide(self, *args: Any, **options: Any) -> Any:
        return self._invoke("decide", False, args, options)

    @overload
    def decide_stream(
        self,
        question: DecideQuestion | Rule,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[DecideRow]: ...
    @overload
    def decide_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[DecideRow]: ...
    def decide_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("decide", True, args, options)

    @overload
    def filter(
        self,
        question: FilterQuestion,
        records: Iterable[T],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> KeptStream[T]: ...
    @overload
    def filter(
        self,
        question: str,
        records: Iterable[T],
        *,
        threshold: float | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> KeptStream[T]: ...
    def filter(self, *args: Any, **options: Any) -> Any:
        """Yield kept original records, then raise once for accumulated failures."""
        return KeptStream(self._invoke("filter", True, args, {**options, "kept": True}))

    @overload
    def choose(
        self,
        question: ChooseQuestion[_Label] | Rule,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ChooseRow[_Label]: ...
    @overload
    def choose(
        self,
        question: str,
        record: Record,
        *,
        choices: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ChooseRow[_Label]: ...
    @overload
    def choose(
        self,
        question: str,
        record: Record,
        *,
        choices: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ChooseRow[_Label]: ...
    @overload
    def choose(
        self,
        question: str,
        record: Record,
        *,
        choices_field: str,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ChooseRow[str]: ...
    def choose(self, *args: Any, **options: Any) -> Any:
        return self._invoke("choose", False, args, options)

    @overload
    def choose_stream(
        self,
        question: ChooseQuestion[_Label] | Rule,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        choices: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        choices: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        choices_field: str,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ChooseRow[str]]: ...
    def choose_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("choose", True, args, options)

    @overload
    def tag(
        self,
        question: TagQuestion[_Label],
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> TagRow[_Label]: ...
    @overload
    def tag(
        self,
        question: str,
        record: Record,
        *,
        labels: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> TagRow[_Label]: ...
    @overload
    def tag(
        self,
        question: str,
        record: Record,
        *,
        labels: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> TagRow[_Label]: ...
    def tag(self, *args: Any, **options: Any) -> Any:
        return self._invoke("tag", False, args, options)

    @overload
    def tag_stream(
        self,
        question: TagQuestion[_Label],
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[TagRow[_Label]]: ...
    @overload
    def tag_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        labels: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[TagRow[_Label]]: ...
    @overload
    def tag_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        labels: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[TagRow[_Label]]: ...
    def tag_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("tag", True, args, options)

    @overload
    def score(
        self,
        question: ScoreQuestion,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ScoreRow: ...
    @overload
    def score(
        self,
        question: str,
        record: Record,
        *,
        levels: ChoiceInput[_Label],
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> ScoreRow: ...
    def score(self, *args: Any, **options: Any) -> Any:
        return self._invoke("score", False, args, options)

    @overload
    def score_stream(
        self,
        question: ScoreQuestion,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ScoreRow]: ...
    @overload
    def score_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        levels: ChoiceInput[_Label],
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[ScoreRow]: ...
    def score_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("score", True, args, options)

    @overload
    def rank(
        self,
        question: RankQuestion,
        records: Iterable[T],
        *,
        name: str | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RankRow[T]]: ...
    @overload
    def rank(
        self,
        question: str,
        records: Iterable[T],
        *,
        levels: ChoiceInput[_Label],
        top: int | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RankRow[T]]: ...
    def rank(self, *args: Any, **options: Any) -> Any:
        return self._invoke("rank", True, args, options)

    @overload
    def find(
        self,
        question: FindQuestion,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> FindRow: ...
    @overload
    def find(
        self,
        question: str,
        record: Record,
        *,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> FindRow: ...
    def find(self, *args: Any, **options: Any) -> Any:
        return self._invoke("find", False, args, options)

    @overload
    def find_stream(
        self,
        question: FindQuestion,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[FindRow]: ...
    @overload
    def find_stream(
        self,
        question: str,
        records: Iterable[Record],
        *,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[FindRow]: ...
    def find_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("find", True, args, options)

    @overload
    def recognize(
        self,
        question: RecognizeQuestion,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RecognizeRow: ...
    @overload
    def recognize(
        self,
        record: Record,
        *,
        kinds: Strings,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RecognizeRow: ...
    def recognize(self, *args: Any, **options: Any) -> Any:
        return self._invoke("recognize", False, args, options)

    @overload
    def recognize_stream(
        self,
        question: RecognizeQuestion,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RecognizeRow]: ...
    @overload
    def recognize_stream(
        self,
        records: Iterable[Record],
        *,
        kinds: Strings,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RecognizeRow]: ...
    def recognize_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("recognize", True, args, options)

    @overload
    def relate(
        self,
        question: RelateQuestion,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RelateRow: ...
    @overload
    def relate(
        self,
        record: Record,
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...],
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RelateRow: ...
    def relate(self, *args: Any, **options: Any) -> Any:
        return self._invoke("relate", False, args, options)

    @overload
    def relate_stream(
        self,
        question: RelateQuestion,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RelateRow]: ...
    @overload
    def relate_stream(
        self,
        records: Iterable[Record],
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...],
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[RelateRow]: ...
    def relate_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("relate", True, args, options)

    @overload
    def annotate(
        self,
        question: AnnotateQuestion,
        record: Record,
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AnnotateRow: ...
    @overload
    def annotate(
        self,
        toolbox: AnnotationInput,
        record: Record,
        *,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AnnotateRow: ...
    def annotate(self, *args: Any, **options: Any) -> Any:
        return self._invoke("annotate", False, args, options)

    @overload
    def annotate_stream(
        self,
        question: AnnotateQuestion,
        records: Iterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[AnnotateRow]: ...
    @overload
    def annotate_stream(
        self,
        toolbox: AnnotationInput,
        records: Iterable[Record],
        *,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> RowStream[AnnotateRow]: ...
    def annotate_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("annotate", True, args, options)


_default: Client | None = None
_default_lock = RLock()


def default_client() -> Client:
    global _default
    with _default_lock:
        if _default is None:
            _default = Client()
        return _default


def set_default_client(client: Client) -> None:
    """Use this client for module-level calls."""
    if not isinstance(client, Client):
        raise TypeError("client must be a Client")
    global _default
    with _default_lock:
        _default = client


def close_default_client() -> None:
    global _default
    with _default_lock:
        old, _default = _default, None
    if old is not None:
        old.close()


atexit.register(close_default_client)
__all__ = ["Client", "close_default_client", "set_default_client"]
