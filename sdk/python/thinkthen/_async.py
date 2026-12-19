"""Async ownership around the ordinary native client."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterable, Iterable, Mapping
from typing import Any, TypeVar, overload
from weakref import WeakSet

from typing_extensions import TypeForm

from ._client import Client, arguments
from ._questions import (
    AnnotateQuestion,
    AnnotationInput,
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
)
from ._runtime import Cancel, single_record
from ._streams import AsyncCallStream, AsyncKeptStream, AsyncRowStream
from ._types import (
    AnnotateRow,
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


class AsyncClient:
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
        self._client = Client(
            backend=backend,
            url=url,
            model=model,
            api_key=api_key,
            batch=batch,
            max_requests=max_requests,
            retry=retry,
            timeout=timeout,
            allow_shell=allow_shell,
            allow_routines=allow_routines,
        )
        self._active: WeakSet[AsyncRowStream[Any] | AsyncCallStream] = WeakSet()

    @property
    def settings(self) -> ClientSettings:
        return self._client.settings

    @property
    def usage(self) -> Usage:
        """Cumulative usage for this explicit async client."""
        return self._client.usage

    def __repr__(self) -> str:
        return f"AsyncClient({self._client!r})"

    def __reduce__(self) -> tuple[Any, ...]:
        raise TypeError("operational clients cannot be pickled")

    async def __aenter__(self) -> AsyncClient:  # noqa: PYI034 - Python 3.10.
        return self

    async def __aexit__(self, *exception: object) -> None:
        await self.aclose()

    async def aclose(self) -> None:
        active = list(self._active)
        for stream in active:
            stream.cancel()
        for stream in active:
            await stream.aclose()
        await asyncio.to_thread(self._client.close)

    def call(
        self,
        request: Mapping[str, object],
        records: Iterable[Record] | AsyncIterable[Record] | None = None,
    ) -> AsyncCallStream:
        """Run any operation the core offers; see ``Client.call``."""
        stream = AsyncCallStream(
            lambda: self._client._call(request, records, asynchronous=True)
        )
        self._active.add(stream)
        return stream

    def _rows(
        self,
        function: str,
        question: object,
        records: Iterable[Any] | AsyncIterable[Any],
        *,
        name: str | None = None,
        cancel: Cancel | None = None,
        **options: Any,
    ) -> AsyncRowStream[Any]:
        handle = cancel._child() if cancel is not None else Cancel()
        stream: AsyncRowStream[Any] = AsyncRowStream(
            lambda: self._client._rows(
                function,
                question,
                records,
                name=name,
                cancel=handle,
                asynchronous=True,
                **options,
            ),
            handle.cancel,
            function=function,
            question=question,
        )
        self._active.add(stream)
        if cancel is not None:
            cancel._watch(stream.cancel)
        return stream

    async def _single(
        self, function: str, question: object, record: Record, **options: Any
    ) -> Any:
        single_record(function, record)
        async with self._rows(function, question, (record,), **options) as rows:
            row = await anext(rows)
            async for _ in rows:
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
        if collection:
            return self._rows(function, question, records, **options)
        return self._single(function, question, records, **options)

    @overload
    async def decide(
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
    async def decide(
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
    async def decide(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("decide", False, args, options)

    @overload
    def decide_stream(
        self,
        question: DecideQuestion | Rule,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[DecideRow]: ...
    @overload
    def decide_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        threshold: Threshold | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[DecideRow]: ...
    def decide_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("decide", True, args, options)

    @overload
    def filter(
        self,
        question: FilterQuestion,
        records: Iterable[T] | AsyncIterable[T],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncKeptStream[T]: ...
    @overload
    def filter(
        self,
        question: str,
        records: Iterable[T] | AsyncIterable[T],
        *,
        threshold: float | None = None,
        field: str | None = None,
        yes_means: str | None = None,
        no_means: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncKeptStream[T]: ...
    def filter(self, *args: Any, **options: Any) -> Any:
        return AsyncKeptStream(
            self._invoke("filter", True, args, {**options, "kept": True})
        )

    @overload
    async def choose(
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
    async def choose(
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
    async def choose(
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
    async def choose(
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
    async def choose(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("choose", False, args, options)

    @overload
    def choose_stream(
        self,
        question: ChooseQuestion[_Label] | Rule,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        choices: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        choices: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ChooseRow[_Label]]: ...
    @overload
    def choose_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        choices_field: str,
        none_of_the_above: NoneOfTheAbove | None = None,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ChooseRow[str]]: ...
    def choose_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("choose", True, args, options)

    @overload
    async def tag(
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
    async def tag(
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
    async def tag(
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
    async def tag(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("tag", False, args, options)

    @overload
    def tag_stream(
        self,
        question: TagQuestion[_Label],
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[TagRow[_Label]]: ...
    @overload
    def tag_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        labels: TypeForm[_Label],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[TagRow[_Label]]: ...
    @overload
    def tag_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        labels: list[_Label] | tuple[_Label, ...],
        threshold: float | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[TagRow[_Label]]: ...
    def tag_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("tag", True, args, options)

    @overload
    async def score(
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
    async def score(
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
    async def score(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("score", False, args, options)

    @overload
    def score_stream(
        self,
        question: ScoreQuestion,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ScoreRow]: ...
    @overload
    def score_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        levels: ChoiceInput[_Label],
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[ScoreRow]: ...
    def score_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("score", True, args, options)

    @overload
    def rank(
        self,
        question: RankQuestion,
        records: Iterable[T] | AsyncIterable[T],
        *,
        name: str | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RankRow[T]]: ...
    @overload
    def rank(
        self,
        question: str,
        records: Iterable[T] | AsyncIterable[T],
        *,
        levels: ChoiceInput[_Label],
        top: int | None = None,
        field: str | None = None,
        descriptions: Descriptions[_Label] | None = None,
        name: str | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RankRow[T]]: ...
    def rank(self, *args: Any, **options: Any) -> Any:
        return self._invoke("rank", True, args, options)

    @overload
    async def find(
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
    async def find(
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
    async def find(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("find", False, args, options)

    @overload
    def find_stream(
        self,
        question: FindQuestion,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[FindRow]: ...
    @overload
    def find_stream(
        self,
        question: str,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[FindRow]: ...
    def find_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("find", True, args, options)

    @overload
    async def recognize(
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
    async def recognize(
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
    async def recognize(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("recognize", False, args, options)

    @overload
    def recognize_stream(
        self,
        question: RecognizeQuestion,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RecognizeRow]: ...
    @overload
    def recognize_stream(
        self,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        kinds: Strings,
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RecognizeRow]: ...
    def recognize_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("recognize", True, args, options)

    @overload
    async def relate(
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
    async def relate(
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
    async def relate(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("relate", False, args, options)

    @overload
    def relate_stream(
        self,
        question: RelateQuestion,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RelateRow]: ...
    @overload
    def relate_stream(
        self,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        rules: list[RelationRule] | tuple[RelationRule, ...],
        threshold: float | None = None,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[RelateRow]: ...
    def relate_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("relate", True, args, options)

    @overload
    async def annotate(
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
    async def annotate(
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
    async def annotate(self, *args: Any, **options: Any) -> Any:
        return await self._invoke("annotate", False, args, options)

    @overload
    def annotate_stream(
        self,
        question: AnnotateQuestion,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[AnnotateRow]: ...
    @overload
    def annotate_stream(
        self,
        toolbox: AnnotationInput,
        records: Iterable[Record] | AsyncIterable[Record],
        *,
        field: str | None = None,
        name: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
    ) -> AsyncRowStream[AnnotateRow]: ...
    def annotate_stream(self, *args: Any, **options: Any) -> Any:
        return self._invoke("annotate", True, args, options)


__all__ = ["AsyncClient"]
