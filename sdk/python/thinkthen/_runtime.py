"""The general call, errors by class, conversion and cancellation."""

from __future__ import annotations

import json
import math
from collections.abc import (
    AsyncIterable,
    Callable,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from datetime import date
from threading import Lock
from typing import Any, NoReturn, TypeVar, cast
from weakref import WeakMethod

from . import _native
from ._types import (
    BackendError,
    Cancelled,
    Failed,
    InternalError,
    Record,
    SetupError,
    ThinkThenError,
    UsageError,
)

T = TypeVar("T")
# The interface major version this layer was built for.
INTERFACE_MAJOR = 6
_CLASSES: dict[str, type[ThinkThenError]] = {
    "usage": UsageError,
    "setup": SetupError,
    "backend": BackendError,
    "record": Failed,
    "cancelled": Cancelled,
    "internal": InternalError,
}


def error(
    native: _native.Error,
    failed: Callable[[list[Any]], tuple[Any, ...]] | None = None,
) -> ThinkThenError:
    """The core's error report as the exception type its class names."""
    report = json.loads(native.args[0])
    code, message, status = report["code"], report["message"], report.get("http_status")
    if report.get("failed"):
        rows = () if failed is None else failed(report["failed"])
        return Failed(code, message, status, rows)
    return _CLASSES[report["class"]](code, message, status)


def binding(
    call: Callable[[], T],
    failed: Callable[[list[Any]], tuple[Any, ...]] | None = None,
) -> T:
    try:
        return call()
    except KeyboardInterrupt:
        reject("local.cancelled")
    except _native.Error as native:
        raise error(native, failed) from None


def reject(
    code: str, function: str | None = None, *, site: str | None = None
) -> NoReturn:
    """Raise the error the layer raises itself, worded by the core."""
    binding(lambda: _native.layer_error(code, function, site))
    raise AssertionError(code)  # pragma: no cover - layer_error always raises.


def request_text(
    request: Mapping[str, object],
    held: Callable[[], Sequence[object] | None] | None = None,
    *,
    allow_routines: bool = False,
    routine_files: Sequence[str] | None = None,
    routine_dirs: Sequence[str] | None = None,
    routine_hash: str | None = None,
) -> tuple[str, bool]:
    """The request's JSON, and whether it carries the held records.

    ``held`` gives the records of a list or tuple the caller holds. They go in
    the request, so the core has all its input at once and never sends a
    part-filled batch while the caller reads. The request is admitted first, so
    a refused one converts no record. When a record will not encode, each is
    sent one at a time instead.
    """
    text = encode(request, "usage.question")
    if held is not None:
        admit(
            text,
            allow_routines=allow_routines,
            routine_files=routine_files,
            routine_dirs=routine_dirs,
            routine_hash=routine_hash,
        )
        values = held()
        carried = None if values is None else _json({**request, "records": values})
        if carried is not None:
            return carried, True
    return text, False


def call(
    request: Mapping[str, object],
    client: _native.NativeClient | None = None,
    records: Iterator[tuple[bool, str | None]] | None = None,
    held: Callable[[], Sequence[object] | None] | None = None,
    *,
    allow_shell: bool = False,
    allow_routines: bool = False,
    routine_files: Sequence[str] | None = None,
    routine_dirs: Sequence[str] | None = None,
    routine_hash: str | None = None,
) -> _native.NativeCall:
    """Open a general call; the request names its operation."""
    text, carried = request_text(
        request,
        held,
        allow_routines=allow_routines,
        routine_files=routine_files,
        routine_dirs=routine_dirs,
        routine_hash=routine_hash,
    )
    return binding(
        lambda: _native.call(
            text,
            client,
            None if carried else records,
            allow_shell,
            allow_routines,
            routine_files,
            routine_dirs,
            routine_hash,
        )
    )


def admit(
    text: str,
    *,
    allow_routines: bool = False,
    routine_files: Sequence[str] | None = None,
    routine_dirs: Sequence[str] | None = None,
    routine_hash: str | None = None,
) -> None:
    """Raise the core's refusal of a request, asked with no client to open.

    Held records are converted before the call opens, and a caller's
    ``convert`` runs their own code, so the request is admitted first: a
    refused question converts no record.
    """
    # The core checks the request, running nothing, and refuses it as opening
    # it would.
    binding(
        lambda: _native.call(
            f'{{"operation":"admit","request":{text}}}',
            None,
            None,
            False,
            allow_routines,
            routine_files,
            routine_dirs,
            routine_hash,
        )
    ).close()


class Held:
    """The caller's records a call was sent, by position, until it settles them.

    A failed filter row is not shown, so its record moves to ``failed`` for
    the error that names it.
    """

    __slots__ = ("_native", "_settled", "failed", "records")

    def __init__(self) -> None:
        self.records: dict[int, object] = {}
        self.failed: dict[int, object] = {}
        self._native: _native.NativeCall | None = None
        self._settled = 0

    def follow(self, native: _native.NativeCall) -> None:
        self._native = native

    def settle(self) -> None:
        """Drop every record at or below the call's settled count."""
        settled = 0 if self._native is None else self._native.settled
        for position in range(self._settled + 1, settled + 1):
            self.records.pop(position, None)
        self._settled = max(self._settled, settled)

    def clear(self) -> None:
        self.records.clear()
        self.failed.clear()


def held(
    records: object,
    originals: Held,
    convert: Callable[[object], object] | None = None,
) -> Callable[[], Sequence[object] | None] | None:
    """A list or tuple as the request's records, kept by position.

    One with its own iterator may read its records in its own way and time, so
    it is read as a stream.
    """
    if not isinstance(records, (list, tuple)) or type(records).__iter__ not in (
        list.__iter__,
        tuple.__iter__,
    ):
        return None
    values = cast(Sequence[object], records)

    def given() -> Sequence[object] | None:
        originals.records.update(enumerate(values, 1))
        if convert is None:
            return values
        try:
            return [v if isinstance(v, str) else convert(v) for v in values]
        except Exception:  # noqa: BLE001 - arbitrary caller conversion can raise.
            return None

    return given


def report(
    request: Mapping[str, object],
    client: _native.NativeClient | None = None,
    *,
    allow_routines: bool = False,
    routine_files: Sequence[str] | None = None,
    routine_dirs: Sequence[str] | None = None,
    routine_hash: str | None = None,
) -> str:
    """The JSON text of the one result of an operation that gives one."""
    native = call(
        request,
        client,
        allow_routines=allow_routines,
        routine_files=routine_files,
        routine_dirs=routine_dirs,
        routine_hash=routine_hash,
    )
    try:
        result = binding(native.receive)
    finally:
        native.close()
    assert result is not None
    return result


def describe() -> dict[str, Any]:
    """Every operation with its schemas, the error codes and the interface version."""
    return dict(json.loads(report({"operation": "describe"})))


def _json(
    value: object, convert: Callable[[object], object] | None = None
) -> str | None:
    try:
        text = json.dumps(
            value if convert is None else convert(value),
            ensure_ascii=False,
            allow_nan=False,
        )
        text.encode("utf-8")
    except Exception:  # noqa: BLE001 - arbitrary caller conversion can raise.
        return None
    return text


def encode(value: object, code: str) -> str:
    text = _json(value)
    if text is None:
        reject(code)
    return text


def normalize(value: object, missing: Callable[[object], bool]) -> object:
    """Translate frame values into JSON values before shared serialization."""
    if missing(value) or isinstance(value, float) and math.isnan(value):
        return None
    if isinstance(value, date):
        return value.isoformat()
    if isinstance(value, dict):
        return {key: normalize(item, missing) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [normalize(item, missing) for item in value]
    return value


def single_record(function: str, record: object) -> None:
    """Refuse collection-shaped host values before starting a single call."""
    frame = any(
        parent.__module__.split(".")[0] in {"pandas", "polars"}
        and parent.__name__ in {"Series", "DataFrame", "LazyFrame"}
        for parent in type(record).__mro__
    )
    collection = isinstance(record, (Iterable, AsyncIterable)) and not isinstance(
        record, (str, Mapping)
    )
    if collection or frame:
        reject("usage.record-kind", function)


def entry(
    originals: Held,
    position: int,
    record: object,
    convert: Callable[[object], object] | None = None,
) -> tuple[bool, str | None]:
    """One record as the call takes it, held by its position."""
    originals.settle()
    originals.records[position] = record
    if isinstance(record, str):
        text = record if _json(record) is not None else None
        return text is not None, text
    return False, _json(record, convert)


def source(
    records: Iterable[Record],
    originals: Held,
    convert: Callable[[object], object] | None = None,
) -> Iterator[tuple[bool, str | None]]:
    """Each record as the call takes it, keeping the caller's object by position."""
    for position, record in enumerate(records, 1):
        yield entry(originals, position, record, convert)


class Cancel:
    __slots__ = ("__weakref__", "_callbacks", "_cancelled", "_lock")

    def __init__(self) -> None:
        self._callbacks: list[WeakMethod[Callable[[], None]]] = []
        self._lock = Lock()
        self._cancelled = False

    def _child(self) -> Cancel:
        child = Cancel()
        self._watch(child.cancel)
        return child

    def _watch(self, callback: Callable[[], None]) -> None:
        with self._lock:
            cancelled = self._cancelled
            if not cancelled:
                self._callbacks = [ref for ref in self._callbacks if ref() is not None]
                self._callbacks.append(WeakMethod(callback))
        if cancelled:
            callback()

    def cancel(self) -> None:
        with self._lock:
            self._cancelled = True
            callbacks, self._callbacks = self._callbacks, []
        for ref in callbacks:
            callback = ref()
            if callback is not None:
                callback()


_description = describe()
if _description["interface"]["major"] != INTERFACE_MAJOR:
    reject("usage.abi")
# Every error code the core can give, in its order.
CODES: tuple[str, ...] = tuple(entry["code"] for entry in _description["codes"])


__all__ = ["Cancel"]
