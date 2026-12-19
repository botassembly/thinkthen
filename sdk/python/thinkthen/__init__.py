"""Typed questions about records through one shared engine."""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from typing import Any, TypeVar, overload

from typing_extensions import TypeForm

from . import _loader as _loader
from ._async import AsyncClient as AsyncClient
from ._client import (
    Client as Client,
    close_default_client as close_default_client,
    default_client,
    set_default_client as set_default_client,
)
from ._questions import (
    AnnotateQuestion as AnnotateQuestion,
    AnnotationInput as AnnotationInput,
    AnnotationQuestion as AnnotationQuestion,
    AnnotationQuestions as AnnotationQuestions,
    ChooseQuestion as ChooseQuestion,
    DecideQuestion as DecideQuestion,
    FilterQuestion as FilterQuestion,
    FindQuestion as FindQuestion,
    NonAnnotateQuestion as NonAnnotateQuestion,
    RankQuestion as RankQuestion,
    RecognizeQuestion as RecognizeQuestion,
    RelateQuestion as RelateQuestion,
    Rule as Rule,
    ScoreQuestion as ScoreQuestion,
    TagQuestion as TagQuestion,
    Toolbox as Toolbox,
)
from ._routines import (
    Routine as Routine,
    RoutineDescription as RoutineDescription,
    RoutineSummary as RoutineSummary,
    describe_routine as describe_routine,
    list_routines as list_routines,
)
from ._runtime import Cancel as Cancel, describe as describe
from ._streams import (
    AsyncCallStream as AsyncCallStream,
    AsyncKeptStream as AsyncKeptStream,
    AsyncRowStream as AsyncRowStream,
    CallStream as CallStream,
    KeptStream as KeptStream,
    RowStream as RowStream,
)
from ._types import (
    AnnotateRow as AnnotateRow,
    Backend as Backend,
    BackendError as BackendError,
    BackendInput as BackendInput,
    Band as Band,
    BoundaryTag as BoundaryTag,
    Cancelled as Cancelled,
    ChoiceInput,
    ChooseOutcome as ChooseOutcome,
    ChooseRow as ChooseRow,
    ClientSettings as ClientSettings,
    DecideOutcome as DecideOutcome,
    DecideRow as DecideRow,
    Descriptions,
    Distinct as Distinct,
    Failed as Failed,
    FailedRowsWarning as FailedRowsWarning,
    FilterOutcome as FilterOutcome,
    FindOutcome as FindOutcome,
    FindRow as FindRow,
    Function as Function,
    InternalError as InternalError,
    JSONValue as JSONValue,
    KindDetail as KindDetail,
    LabelDetail as LabelDetail,
    LevelDetail as LevelDetail,
    Name as Name,
    NoAnswer as NoAnswer,
    NoneOfTheAbove as NoneOfTheAbove,
    Outcome as Outcome,
    PieceDetail as PieceDetail,
    RankRow as RankRow,
    RecognizeDetail as RecognizeDetail,
    RecognizeOutcome as RecognizeOutcome,
    RecognizeRow as RecognizeRow,
    Record as Record,
    RelateOutcome as RelateOutcome,
    RelateRow as RelateRow,
    Relation as Relation,
    RelationDetail as RelationDetail,
    RelationName as RelationName,
    RelationRule as RelationRule,
    RetryPolicy as RetryPolicy,
    RowError as RowError,
    RuleMetadata as RuleMetadata,
    ScoreOutcome as ScoreOutcome,
    ScoreRow as ScoreRow,
    ServiceIdentity as ServiceIdentity,
    SetupError as SetupError,
    Source as Source,
    Span as Span,
    Status as Status,
    Strings as Strings,
    TagOutcome as TagOutcome,
    TagRow as TagRow,
    ThinkThenError as ThinkThenError,
    Threshold as Threshold,
    TokenUsage as TokenUsage,
    Unsure as Unsure,
    Usage as Usage,
    UsageError as UsageError,
    _Label,
)

T = TypeVar("T")


def call(
    request: Mapping[str, object],
    records: Iterable[Record] | None = None,
    *,
    client: Client | None = None,
) -> CallStream:
    """Run any operation the core offers; see ``Client.call``."""
    return (default_client() if client is None else client).call(request, records)


@overload
def decide(
    question: DecideQuestion | Rule,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> DecideRow: ...
@overload
def decide(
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
    client: Client | None = None,
) -> DecideRow: ...
def decide(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).decide(*args, **kwargs)


@overload
def decide_stream(
    question: DecideQuestion | Rule,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[DecideRow]: ...
@overload
def decide_stream(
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
    client: Client | None = None,
) -> RowStream[DecideRow]: ...
def decide_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).decide_stream(
        *args, **kwargs
    )


@overload
def filter(
    question: FilterQuestion,
    records: Iterable[T],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> KeptStream[T]: ...
@overload
def filter(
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
    client: Client | None = None,
) -> KeptStream[T]: ...
def filter(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    """Stream the kept records; see ``Client.filter``."""
    return (default_client() if client is None else client).filter(*args, **kwargs)


@overload
def choose(
    question: ChooseQuestion[_Label] | Rule,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> ChooseRow[_Label]: ...
@overload
def choose(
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
    client: Client | None = None,
) -> ChooseRow[_Label]: ...
@overload
def choose(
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
    client: Client | None = None,
) -> ChooseRow[_Label]: ...
@overload
def choose(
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
    client: Client | None = None,
) -> ChooseRow[str]: ...
def choose(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).choose(*args, **kwargs)


@overload
def choose_stream(
    question: ChooseQuestion[_Label] | Rule,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[ChooseRow[_Label]]: ...
@overload
def choose_stream(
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
    client: Client | None = None,
) -> RowStream[ChooseRow[_Label]]: ...
@overload
def choose_stream(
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
    client: Client | None = None,
) -> RowStream[ChooseRow[_Label]]: ...
@overload
def choose_stream(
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
    client: Client | None = None,
) -> RowStream[ChooseRow[str]]: ...
def choose_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).choose_stream(
        *args, **kwargs
    )


@overload
def tag(
    question: TagQuestion[_Label],
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> TagRow[_Label]: ...
@overload
def tag(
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
    client: Client | None = None,
) -> TagRow[_Label]: ...
@overload
def tag(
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
    client: Client | None = None,
) -> TagRow[_Label]: ...
def tag(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).tag(*args, **kwargs)


@overload
def tag_stream(
    question: TagQuestion[_Label],
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[TagRow[_Label]]: ...
@overload
def tag_stream(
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
    client: Client | None = None,
) -> RowStream[TagRow[_Label]]: ...
@overload
def tag_stream(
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
    client: Client | None = None,
) -> RowStream[TagRow[_Label]]: ...
def tag_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).tag_stream(*args, **kwargs)


@overload
def score(
    question: ScoreQuestion,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> ScoreRow: ...
@overload
def score(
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
    client: Client | None = None,
) -> ScoreRow: ...
def score(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).score(*args, **kwargs)


@overload
def score_stream(
    question: ScoreQuestion,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[ScoreRow]: ...
@overload
def score_stream(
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
    client: Client | None = None,
) -> RowStream[ScoreRow]: ...
def score_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).score_stream(
        *args, **kwargs
    )


@overload
def rank(
    question: RankQuestion,
    records: Iterable[T],
    *,
    name: str | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[RankRow[T]]: ...
@overload
def rank(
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
    client: Client | None = None,
) -> RowStream[RankRow[T]]: ...
def rank(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).rank(*args, **kwargs)


@overload
def find(
    question: FindQuestion,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> FindRow: ...
@overload
def find(
    question: str,
    record: Record,
    *,
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> FindRow: ...
def find(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).find(*args, **kwargs)


@overload
def find_stream(
    question: FindQuestion,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[FindRow]: ...
@overload
def find_stream(
    question: str,
    records: Iterable[Record],
    *,
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[FindRow]: ...
def find_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).find_stream(*args, **kwargs)


@overload
def recognize(
    question: RecognizeQuestion,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RecognizeRow: ...
@overload
def recognize(
    record: Record,
    *,
    kinds: Strings,
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RecognizeRow: ...
def recognize(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).recognize(*args, **kwargs)


@overload
def recognize_stream(
    question: RecognizeQuestion,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[RecognizeRow]: ...
@overload
def recognize_stream(
    records: Iterable[Record],
    *,
    kinds: Strings,
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[RecognizeRow]: ...
def recognize_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).recognize_stream(
        *args, **kwargs
    )


@overload
def relate(
    question: RelateQuestion,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RelateRow: ...
@overload
def relate(
    record: Record,
    *,
    rules: list[RelationRule] | tuple[RelationRule, ...],
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RelateRow: ...
def relate(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).relate(*args, **kwargs)


@overload
def relate_stream(
    question: RelateQuestion,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[RelateRow]: ...
@overload
def relate_stream(
    records: Iterable[Record],
    *,
    rules: list[RelationRule] | tuple[RelationRule, ...],
    threshold: float | None = None,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[RelateRow]: ...
def relate_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).relate_stream(
        *args, **kwargs
    )


@overload
def annotate(
    question: AnnotateQuestion,
    record: Record,
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> AnnotateRow: ...
@overload
def annotate(
    toolbox: AnnotationInput,
    record: Record,
    *,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> AnnotateRow: ...
def annotate(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).annotate(*args, **kwargs)


@overload
def annotate_stream(
    question: AnnotateQuestion,
    records: Iterable[Record],
    *,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[AnnotateRow]: ...
@overload
def annotate_stream(
    toolbox: AnnotationInput,
    records: Iterable[Record],
    *,
    field: str | None = None,
    name: str | None = None,
    distinct: Distinct | None = None,
    max_asks_per_record: int | None = None,
    cancel: Cancel | None = None,
    client: Client | None = None,
) -> RowStream[AnnotateRow]: ...
def annotate_stream(*args: Any, client: Client | None = None, **kwargs: Any) -> Any:
    return (default_client() if client is None else client).annotate_stream(
        *args, **kwargs
    )


__all__ = [
    "AnnotateQuestion",
    "AnnotateRow",
    "AnnotationQuestion",
    "AnnotationQuestions",
    "AsyncCallStream",
    "AsyncClient",
    "AsyncKeptStream",
    "AsyncRowStream",
    "Backend",
    "BackendError",
    "BackendInput",
    "Band",
    "BoundaryTag",
    "CallStream",
    "Cancel",
    "Cancelled",
    "ChooseOutcome",
    "ChooseQuestion",
    "ChooseRow",
    "Client",
    "ClientSettings",
    "DecideOutcome",
    "DecideQuestion",
    "DecideRow",
    "Distinct",
    "Failed",
    "FailedRowsWarning",
    "FilterOutcome",
    "FilterQuestion",
    "FindOutcome",
    "FindQuestion",
    "FindRow",
    "Function",
    "InternalError",
    "JSONValue",
    "KeptStream",
    "KindDetail",
    "LabelDetail",
    "LevelDetail",
    "Name",
    "NoAnswer",
    "NonAnnotateQuestion",
    "NoneOfTheAbove",
    "Outcome",
    "PieceDetail",
    "RankQuestion",
    "RankRow",
    "RecognizeDetail",
    "RecognizeOutcome",
    "RecognizeQuestion",
    "RecognizeRow",
    "Record",
    "RelateOutcome",
    "RelateQuestion",
    "RelateRow",
    "Relation",
    "RelationDetail",
    "RelationName",
    "RelationRule",
    "RetryPolicy",
    "Routine",
    "RoutineDescription",
    "RoutineSummary",
    "RowError",
    "RowStream",
    "Rule",
    "RuleMetadata",
    "ScoreOutcome",
    "ScoreQuestion",
    "ScoreRow",
    "ServiceIdentity",
    "SetupError",
    "Source",
    "Span",
    "Status",
    "Strings",
    "TagOutcome",
    "TagQuestion",
    "TagRow",
    "ThinkThenError",
    "Threshold",
    "TokenUsage",
    "Toolbox",
    "Unsure",
    "Usage",
    "UsageError",
    "annotate",
    "annotate_stream",
    "call",
    "choose",
    "choose_stream",
    "close_default_client",
    "decide",
    "decide_stream",
    "describe",
    "describe_routine",
    "find",
    "find_stream",
    "list_routines",
    "rank",
    "recognize",
    "recognize_stream",
    "relate",
    "relate_stream",
    "score",
    "score_stream",
    "set_default_client",
    "tag",
    "tag_stream",
]
