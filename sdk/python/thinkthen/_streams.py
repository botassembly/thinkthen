"""Owned sync and async iteration over one native operation."""

from __future__ import annotations

import asyncio
import json
import logging
from collections.abc import (
    AsyncIterable,
    AsyncIterator,
    Callable,
    Iterable,
    Iterator,
    Mapping,
)
from enum import Enum
from types import TracebackType
from typing import TYPE_CHECKING, Any, Generic, TypeVar, cast

from typing_extensions import Self

if TYPE_CHECKING:
    import pandas as pd
    import polars as pl

from . import _native
from ._decode import result as decoded
from ._runtime import Held, binding, entry
from ._types import FilterRow

R_co = TypeVar("R_co", covariant=True)
T = TypeVar("T")
T_co = TypeVar("T_co", covariant=True)
# Loop turns an async read waits before it waits on a timer.
_TURNS = 64


class RowStream(Iterator[R_co], Generic[R_co]):
    def __init__(
        self,
        native: _native.NativeCall,
        originals: Held,
        remaining: int = 0,
        *,
        function: str,
        question: object,
        members: Mapping[str, Enum] | None = None,
        children: Mapping[str, Mapping[str, Enum]] | None = None,
        cancel: object = None,
        records: Iterable[Any] | AsyncIterable[Any] | None = None,
        kept: bool = False,
    ) -> None:
        self._native = native
        self._originals = originals
        originals.follow(native)
        self._function = function
        self._question = question
        self._members = members
        self._children = children
        self._remaining = remaining
        self._cancel = cancel
        # What an async read sends when the call asks for input.
        self._records = records
        # Whether this is a filter's kept view, whose failed rows go to its error.
        self._kept = kept
        self._closed = False

    def __iter__(self) -> RowStream[R_co]:
        return self

    def _row(self, value: dict[str, Any], item: object) -> Any:
        # The core built the row in this same wheel; it is not checked again.
        return decoded(value, item=item, members=self._members, children=self._children)

    def _take(self, raw: str) -> R_co | None:
        """The row a read gave, or ``None`` for a failed filter row, whose
        record is held for the error that names it."""
        value = json.loads(raw)
        position = value.get("position", 0)
        item = self._originals.records.pop(position, None)
        self._originals.settle()
        if self._kept and value["status"] == "failed":
            self._originals.failed[position] = item
            return None
        self._remaining = max(0, self._remaining - 1)
        row = self._row(value, item)
        if row.error is not None:
            logging.getLogger("thinkthen").debug(
                "%s %s", row.function.value, row.error.code
            )
        return cast(R_co, row)

    def _failed(self, rows: list[Any]) -> tuple[Any, ...]:
        failed = self._originals.failed
        return tuple(self._row(row, failed.pop(row["position"], None)) for row in rows)

    def __next__(self) -> R_co:
        if self._closed:
            raise StopIteration
        try:
            while True:
                raw = binding(self._native.receive, self._failed)
                if raw is None:
                    self.close()
                    raise StopIteration
                row = self._take(raw)
                if row is not None:
                    return row
        except BaseException:
            self.close()
            raise

    def __length_hint__(self) -> int:
        return 0 if self._closed else self._remaining

    def cancel(self) -> None:
        self._native.cancel()

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            self._native.close()
            self._originals.clear()

    def __enter__(self) -> RowStream[R_co]:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()

    def __del__(self) -> None:
        if hasattr(self, "_native"):
            self._native.cancel()

    def to_list(self) -> list[R_co]:
        try:
            return list(self)
        finally:
            self.close()

    def to_pandas(self) -> pd.DataFrame:
        try:
            from .pandas import frame

            rows = self.to_list()
            return frame(rows, function=self._function, question=self._question)
        finally:
            self.close()

    def to_polars(self) -> pl.DataFrame:
        try:
            from .polars import series

            return series(self.to_list(), self._function, self._question).to_frame()
        finally:
            self.close()


class CallStream(Iterator[Any]):
    """The results of one general call, each as plain JSON values."""

    def __init__(self, native: _native.NativeCall) -> None:
        self._native = native
        self._closed = False

    def __iter__(self) -> CallStream:
        return self

    def __next__(self) -> Any:
        if self._closed:
            raise StopIteration
        try:
            raw = binding(self._native.receive, tuple)
        except BaseException:
            self.close()
            raise
        if raw is None:
            self.close()
            raise StopIteration
        return json.loads(raw)

    def cancel(self) -> None:
        self._native.cancel()

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            self._native.close()

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exception: object) -> None:
        self.close()


async def _pause(tries: int) -> None:
    """Wait before asking a call again: loop turns first, since a record just
    sent is usually answered at once, then 1, 2, 4, 8 and 16 ms, then 20 ms."""
    await asyncio.sleep(0 if tries < _TURNS else min(2 ** (tries - _TURNS), 20) / 1000)


class AsyncRowStream(Generic[R_co]):
    """Rows read on the event loop: each read asks the call for its next step
    at once and, when nothing is ready, waits on the loop before asking again,
    so a stream holds no thread."""

    def __init__(
        self,
        create: Callable[[], RowStream[R_co]],
        cancel_pending: Callable[[], None],
        *,
        function: str,
        question: object,
    ) -> None:
        self._create = create
        self._function = function
        self._question = question
        self._cancel_pending = cancel_pending
        self._stream: RowStream[R_co] | None = None
        self._input: Iterator[Any] | AsyncIterator[Any] | None = None
        self._sent = 0
        self._closed = False

    def __aiter__(self) -> AsyncRowStream[R_co]:
        return self

    async def _send(self, stream: RowStream[R_co]) -> None:
        """Send the next record, or end the input."""
        records = stream._records
        if self._input is None and records is not None:
            self._input = (
                aiter(records) if isinstance(records, AsyncIterable) else iter(records)
            )
        try:
            if self._input is None:
                raise StopIteration
            if isinstance(self._input, AsyncIterator):
                record = await anext(self._input)
            else:
                record = next(self._input)
        except (StopIteration, StopAsyncIteration):
            stream._native.end_input()
            return
        self._sent += 1
        item = entry(stream._originals, self._sent, record)
        binding(lambda: stream._native.send(item))

    async def __anext__(self) -> R_co:
        if self._closed:
            raise StopAsyncIteration
        try:
            if self._stream is None:
                self._stream = self._create()
                self._question = self._stream._question
            stream = self._stream
            idle = 0
            while True:
                raw = binding(stream._native.receive_now, stream._failed)
                if raw is None:
                    await _pause(idle)
                    idle += 1
                elif raw == "input":
                    idle = 0
                    await self._send(stream)
                elif raw == "end":
                    raise StopAsyncIteration
                elif (row := stream._take(raw)) is not None:
                    return row
        except BaseException:
            await self.aclose()
            raise

    def cancel(self) -> None:
        self._cancel_pending()
        if self._stream is not None:
            self._stream.cancel()

    async def aclose(self) -> None:
        if self._closed:
            return
        self._closed = True
        self.cancel()
        if self._stream is not None:
            self._stream.close()

    async def __aenter__(self) -> AsyncRowStream[R_co]:
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        await self.aclose()

    def __del__(self) -> None:
        if hasattr(self, "_cancel_pending"):
            self.cancel()

    async def to_list(self) -> list[R_co]:
        try:
            return [row async for row in self]
        finally:
            await self.aclose()

    async def to_pandas(self) -> pd.DataFrame:
        try:
            from .pandas import frame

            return frame(
                await self.to_list(), function=self._function, question=self._question
            )
        finally:
            await self.aclose()

    async def to_polars(self) -> pl.DataFrame:
        try:
            from .polars import series

            return series(
                await self.to_list(), self._function, self._question
            ).to_frame()
        finally:
            await self.aclose()


class KeptStream(Iterator[T_co], Generic[T_co]):
    """Yield kept original records; the core then reports any failures once."""

    def __init__(self, rows: RowStream[FilterRow[Any]]) -> None:
        self._rows = rows

    def __iter__(self) -> KeptStream[T_co]:
        return self

    def __next__(self) -> T_co:
        return cast(T_co, next(self._rows).item)

    def cancel(self) -> None:
        self._rows.cancel()

    def to_list(self) -> list[T_co]:
        """Collect the remaining kept records and close the stream."""
        try:
            return list(self)
        finally:
            self.close()

    def close(self) -> None:
        self._rows.close()

    def __enter__(self) -> KeptStream[T_co]:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()


class AsyncKeptStream(Generic[T_co]):
    """The kept records of one async filter call; see ``KeptStream``."""

    def __init__(self, rows: AsyncRowStream[FilterRow[Any]]) -> None:
        self._rows = rows

    def __aiter__(self) -> AsyncKeptStream[T_co]:
        return self

    async def __anext__(self) -> T_co:
        return cast(T_co, (await anext(self._rows)).item)

    def cancel(self) -> None:
        self._rows.cancel()

    async def to_list(self) -> list[T_co]:
        """Collect the remaining kept records and close the stream."""
        try:
            return [record async for record in self]
        finally:
            await self.aclose()

    async def aclose(self) -> None:
        await self._rows.aclose()

    async def __aenter__(self) -> AsyncKeptStream[T_co]:
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        await self.aclose()


__all__ = ["AsyncKeptStream", "AsyncRowStream", "CallStream", "KeptStream", "RowStream"]
