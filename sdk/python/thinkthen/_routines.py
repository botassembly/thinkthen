"""Tier 1 pure declarative routine discovery, inspection, and execution."""

from __future__ import annotations

import json
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, overload

from ._runtime import Cancel, report
from ._streams import RowStream
from ._types import Distinct, Record, ServiceIdentity

if TYPE_CHECKING:
    from ._client import Client

_ABSENT = object()

ANSWER_TYPE_FUNCTION: Mapping[str, str] = MappingProxyType(
    {
        "boolean": "decide",
        "string": "choose",
        "labels": "tag",
        "number": "score",
        "position": "rank",
        "span": "find",
        "names": "recognize",
        "relations": "relate",
        "annotate": "annotate",
    }
)


def _dirs_arg(routines_dir: str | Path | None) -> tuple[str, ...] | None:
    if routines_dir is None:
        return None
    return (str(Path(routines_dir).expanduser()),)


def _is_local_file(ref: str | Path) -> bool:
    if isinstance(ref, Path):
        return True
    return ref.endswith(".json") or ref.startswith(("./", "../", "/", "\\", "~"))


def _is_dataframe_or_series(value: object) -> bool:
    return any(
        parent.__module__.split(".")[0] in {"pandas", "polars"}
        and parent.__name__ in {"Series", "DataFrame", "LazyFrame"}
        for parent in type(value).__mro__
    )


def _pointer_tokens(pointer: str) -> tuple[str, ...]:
    if not pointer.startswith("/") or len(pointer) < 2:
        raise ValueError("field must be a non-root JSON Pointer starting with /")
    return tuple(
        segment.replace("~1", "/").replace("~0", "~")
        for segment in pointer[1:].split("/")
    )


def _get_pointer(mapping: Mapping[str, Any], tokens: tuple[str, ...]) -> object:
    current: Any = mapping
    for token in tokens:
        if not isinstance(current, Mapping) or token not in current:
            return _ABSENT
        current = current[token]
    return current


def _set_pointer(
    mapping: Mapping[str, Any], tokens: tuple[str, ...], value: object
) -> dict[str, Any]:
    copied = dict(mapping)
    key = tokens[0]
    if len(tokens) == 1:
        if value is _ABSENT:
            copied.pop(key, None)
        else:
            copied[key] = value
        return copied
    child = copied.get(key)
    nested = child if isinstance(child, Mapping) else {}
    copied[key] = _set_pointer(nested, tokens[1:], value)
    return copied


def remap_record_field(
    record: object,
    field: str | None,
    text_field: str | None,
) -> object:
    """Bind caller ``field`` pointer into the routine's declared ``text_field``."""
    if field is None:
        return record
    source_tokens = _pointer_tokens(field)
    if text_field is None:
        raise ValueError("routine declares no text_field for field= binding")
    target_tokens = _pointer_tokens(text_field)
    if not isinstance(record, Mapping):
        return record
    if source_tokens == target_tokens:
        return record
    extracted = _get_pointer(record, source_tokens)
    return _set_pointer(record, target_tokens, extracted)


def _decode_identity(raw: object) -> ServiceIdentity | None:
    if not isinstance(raw, Mapping):
        return None
    return ServiceIdentity(
        adapter_path=str(raw["adapter_path"]),
        address_digest=str(raw["address_digest"]),
        model=str(raw["model"]),
    )


@dataclass(frozen=True, slots=True)
class RoutineSummary:
    """Compact metadata for one admitted Tier 1 routine."""

    id: str
    routine_hash: str
    description: str
    tags: tuple[str, ...]
    answer_type: str
    row_cardinality: str


@dataclass(frozen=True, slots=True)
class RoutineDescription:
    """Full execution and disclosure contract for one admitted Tier 1 routine."""

    id: str
    routine_hash: str
    description: str
    input_schema: Mapping[str, Any]
    disclosed_fields: tuple[str, ...]
    answer_type: str
    supports_unsure: bool
    row_cardinality: str
    max_asks_per_record: int
    service_identity: ServiceIdentity | None = None


def _parse_summary(raw: Mapping[str, Any]) -> RoutineSummary:
    return RoutineSummary(
        id=str(raw["id"]),
        routine_hash=str(raw["routine_hash"]),
        description=str(raw["description"]),
        tags=tuple(raw.get("tags", ())),
        answer_type=str(raw["answer_type"]),
        row_cardinality=str(raw["row_cardinality"]),
    )


def _parse_description(raw: Mapping[str, Any]) -> RoutineDescription:
    return RoutineDescription(
        id=str(raw["id"]),
        routine_hash=str(raw["routine_hash"]),
        description=str(raw["description"]),
        input_schema=MappingProxyType(dict(raw["input_schema"])),
        disclosed_fields=tuple(raw["disclosed_fields"]),
        answer_type=str(raw["answer_type"]),
        supports_unsure=bool(raw["supports_unsure"]),
        row_cardinality=str(raw["row_cardinality"]),
        max_asks_per_record=int(raw["max_asks_per_record"]),
        service_identity=_decode_identity(raw.get("service_identity")),
    )


def list_routines(
    *,
    tag: str | None = None,
    routines_dir: str | Path | None = None,
) -> list[RoutineSummary]:
    """List admitted Tier 1 routines from installed pack directories."""
    request: dict[str, object] = {"operation": "routine", "action": "list"}
    if tag is not None:
        request["tag"] = tag
    raw = json.loads(
        report(
            request,
            allow_routines=True,
            routine_dirs=_dirs_arg(routines_dir),
        )
    )
    return [_parse_summary(item) for item in raw.get("routines", ())]


def describe_routine(
    routine: str | Path | Routine,
    *,
    routines_dir: str | Path | None = None,
) -> RoutineDescription:
    """Describe one admitted Tier 1 routine by ``<pack>:<path>`` ID or local JSON file."""
    if isinstance(routine, Routine):
        return routine.describe()
    loaded = Routine.load(routine, routines_dir=routines_dir)
    return loaded.describe()


class Routine:
    """An admitted Tier 1 pure declarative routine."""

    __slots__ = ("_description", "_dirs", "_file_path")

    def __init__(
        self,
        description: RoutineDescription,
        *,
        file_path: str | None = None,
        dirs: tuple[str, ...] | None = None,
    ) -> None:
        self._description = description
        self._file_path = file_path
        self._dirs = dirs

    @classmethod
    def load(
        cls,
        ref: str | Path,
        *,
        routines_dir: str | Path | None = None,
    ) -> Routine:
        """Load and verify a Tier 1 routine from ``<pack>:<path>`` or a local JSON file."""
        if _is_local_file(ref):
            file_path = str(Path(ref).expanduser())
            listed = json.loads(
                report(
                    {"operation": "routine", "action": "list"},
                    allow_routines=True,
                    routine_files=(file_path,),
                )
            )
            summary = listed["routines"][0]
            routine_id = summary["id"]
            routine_hash = summary["routine_hash"]
            described = json.loads(
                report(
                    {"operation": "routine", "action": "describe", "id": routine_id},
                    allow_routines=True,
                    routine_files=(file_path,),
                    routine_hash=routine_hash,
                )
            )
            return cls(_parse_description(described), file_path=file_path)

        dirs = _dirs_arg(routines_dir)
        described = json.loads(
            report(
                {"operation": "routine", "action": "describe", "id": str(ref)},
                allow_routines=True,
                routine_dirs=dirs,
            )
        )
        return cls(_parse_description(described), dirs=dirs)

    @property
    def id(self) -> str:
        return self._description.id

    @property
    def routine_hash(self) -> str:
        return self._description.routine_hash

    @property
    def description(self) -> str:
        return self._description.description

    @property
    def input_schema(self) -> Mapping[str, Any]:
        return self._description.input_schema

    @property
    def disclosed_fields(self) -> tuple[str, ...]:
        return self._description.disclosed_fields

    @property
    def answer_type(self) -> str:
        return self._description.answer_type

    @property
    def supports_unsure(self) -> bool:
        return self._description.supports_unsure

    @property
    def row_cardinality(self) -> str:
        return self._description.row_cardinality

    @property
    def max_asks_per_record(self) -> int:
        return self._description.max_asks_per_record

    @property
    def service_identity(self) -> ServiceIdentity | None:
        return self._description.service_identity

    @property
    def _text_field(self) -> str | None:
        value = self._description.input_schema.get("x-text-field")
        return value if isinstance(value, str) else None

    @property
    def _routine_files(self) -> tuple[str, ...] | None:
        return None if self._file_path is None else (self._file_path,)

    def describe(self) -> RoutineDescription:
        """Return this routine's immutable contract description."""
        return self._description

    def run_stream(
        self,
        records: Iterable[Any],
        *,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
        client: Client | None = None,
        convert: Callable[[object], object] | None = None,
    ) -> RowStream[Any]:
        """Stream typed rows for a collection of records."""
        from ._client import Client, default_client

        if _is_dataframe_or_series(records):
            raise TypeError(
                "pass a pandas or Polars object via .thinkthen.run(routine, ...), "
                "not routine.run(...)"
            )
        if client is not None and not isinstance(client, Client):
            raise TypeError(
                f"client must be a thinkthen.Client, not {type(client).__name__}"
            )

        text_field = self._text_field
        if field is not None:
            _pointer_tokens(field)
            if text_field is None:
                raise ValueError("routine declares no text_field for field= binding")

        def prepare(value: object) -> object:
            converted = value if convert is None else convert(value)
            return remap_record_field(converted, field, text_field)

        selected = default_client() if client is None else client
        return selected._routine_rows(
            self,
            records,
            prepare if (field is not None or convert is not None) else None,
            distinct=distinct,
            max_asks_per_record=max_asks_per_record,
            cancel=cancel,
        )

    @overload
    def run(
        self,
        record_or_records: str | Mapping[str, Any] | float | bool | None,
        *,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
        client: Client | None = None,
    ) -> Any: ...

    @overload
    def run(
        self,
        record_or_records: Iterable[Record],
        *,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
        client: Client | None = None,
    ) -> RowStream[Any]: ...

    def run(
        self,
        record_or_records: Any,
        *,
        field: str | None = None,
        distinct: Distinct | None = None,
        max_asks_per_record: int | None = None,
        cancel: Cancel | None = None,
        client: Client | None = None,
    ) -> Any:
        """Run on one record (raising on failure) or stream rows for a collection."""
        if _is_dataframe_or_series(record_or_records):
            raise TypeError(
                "pass a pandas or Polars object via .thinkthen.run(routine, ...), "
                "not routine.run(...)"
            )
        is_collection = isinstance(record_or_records, Iterable) and not isinstance(
            record_or_records, (str, bytes, Mapping)
        )
        if is_collection:
            return self.run_stream(
                record_or_records,
                field=field,
                distinct=distinct,
                max_asks_per_record=max_asks_per_record,
                cancel=cancel,
                client=client,
            )
        with self.run_stream(
            (record_or_records,),
            field=field,
            distinct=distinct,
            max_asks_per_record=max_asks_per_record,
            cancel=cancel,
            client=client,
        ) as rows:
            collected = rows.to_list()
        if not collected:
            return None
        row = collected[0]
        row._raise_own_failure()
        return row

    def __repr__(self) -> str:
        return f"Routine({self.id!r}, hash={self.routine_hash!r})"


__all__ = [
    "Routine",
    "RoutineDescription",
    "RoutineSummary",
    "describe_routine",
    "list_routines",
]
