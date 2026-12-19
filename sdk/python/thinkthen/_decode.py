"""Translate the engine's typed contract into independent Python values."""

from __future__ import annotations

import json
from collections.abc import Mapping
from dataclasses import fields, is_dataclass
from enum import Enum
from types import MappingProxyType
from typing import Any

from . import _native, _types as t

_ROWS = {
    value.value: getattr(t, value.value.capitalize() + "Row") for value in t.Function
}
_OUTCOMES = {
    value.value: getattr(t, value.value.capitalize() + "Outcome")
    for value in t.Function
    if value not in {t.Function.ANNOTATE, t.Function.RANK}
}


def relation(value: dict[str, Any]) -> t.Relation:
    return t.Relation(
        source=t.RelationName(**value["source"]),
        target=t.RelationName(**value["target"]),
        relation=value["relation"],
        probability=value["probability"],
        either=value.get("either", False),
    )


def detail(function: str, value: Any) -> Any:
    if value is None:
        return None
    if function in {"choose", "tag"}:
        return t.LabelDetail(MappingProxyType(value["labels"]))
    if function in {"score", "rank"}:
        return t.LevelDetail(tuple(value["levels"]))
    if function == "relate":
        return t.RelationDetail(
            tuple(t.Name(**name) for name in value["names"]),
            tuple(relation(item) for item in value["pairs"]),
        )
    if function == "recognize":
        return t.RecognizeDetail(
            tuple(
                t.PieceDetail(
                    item["text"],
                    item["start"],
                    item["end"],
                    MappingProxyType(
                        {
                            t.BoundaryTag(key): probability
                            for key, probability in item["tags"].items()
                        }
                    ),
                )
                for item in value["pieces"]
            ),
            tuple(
                t.KindDetail(
                    item["text"],
                    item["start"],
                    item["end"],
                    MappingProxyType(item["kinds"]),
                )
                for item in value["names"]
            ),
        )
    return None


def result(
    value: dict[str, Any],
    *,
    child: bool = False,
    item: object = None,
    members: Mapping[str, Enum] | None = None,
    children: Mapping[str, Mapping[str, Enum]] | None = None,
) -> Any:
    function = value["function"]
    answer = value.get("answer")
    if answer is not None:
        if function == "choose":
            answer = (members or {}).get(answer, answer)
        elif function == "tag":
            answer = tuple((members or {}).get(label, label) for label in answer)
        elif function == "find":
            answer = t.Span(**answer)
        elif function == "recognize":
            answer = tuple(t.Name(**name) for name in answer)
        elif function == "relate":
            answer = tuple(relation(pair) for pair in answer)
        elif function == "annotate":
            answer = MappingProxyType(
                {
                    name: result(
                        outcome, child=True, members=(children or {}).get(name)
                    )
                    for name, outcome in answer.items()
                }
            )
    error = value.get("error")
    kwargs: dict[str, Any] = {
        "function": t.Function(function),
        "status": t.Status(value["status"]),
        "_answer": answer,
        "probability": value.get("probability"),
        "error": t.RowError(error["code"], error["message"], error.get("http_status"))
        if error
        else None,
        "detail": detail(function, value.get("detail")),
        "_text": _native.row_text(json.dumps(value)),
    }
    if not child:
        source = value["source"]
        raw_identity = source.get("service_identity")
        identity = (
            t.ServiceIdentity(
                raw_identity["adapter_path"],
                raw_identity["address_digest"],
                raw_identity["model"],
            )
            if isinstance(raw_identity, Mapping)
            else None
        )
        raw_rule = value.get("rule")
        rule_meta = (
            t.RuleMetadata(
                main=raw_rule.get("main"),
                sides=MappingProxyType(dict(raw_rule.get("sides", {}))),
                combined_probability=raw_rule.get("combined_probability"),
                triggered_hard_stops=tuple(raw_rule.get("triggered_hard_stops", ())),
            )
            if isinstance(raw_rule, Mapping)
            else None
        )
        kwargs.update(
            position=value["position"],
            id=value.get("id"),
            source=t.Source(
                source["question_identity"],
                t.Backend(source["backend"]),
                source["model"],
                source.get("name"),
                identity,
                source.get("routine_id"),
                source.get("routine_hash"),
            ),
            rule=rule_meta,
        )
        kwargs["item"] = item
        if function == "filter":
            # The library says whether it kept the record; a failed row has no kept.
            kwargs["_kept"] = value.get("kept", False)
    return (_OUTCOMES if child else _ROWS)[function](**kwargs)


def plain(value: Any) -> Any:
    """Project typed values for column libraries without losing integer ids."""
    if isinstance(value, t._Result):
        result = {
            name: plain(getattr(value, name))
            for name in (
                "function",
                "status",
                "position",
                "id",
                "source",
                "probability",
                "error",
                "detail",
                "rule",
            )
            if getattr(value, name, None) is not None
        }
        if value.answered:
            result["answer"] = plain(value._answer)
        return result
    if isinstance(value, Enum):
        return value.value
    if isinstance(value, t.Source):
        projected: dict[str, Any] = {
            "question_identity": value.question_identity,
            "backend": plain(value.backend),
            "model": value.model,
        }
        if value.name is not None:
            projected["name"] = value.name
        if value.service_identity is not None:
            projected["service_identity"] = plain(value.service_identity)
        if value.routine_id is not None:
            projected["routine_id"] = value.routine_id
        if value.routine_hash is not None:
            projected["routine_hash"] = value.routine_hash
        return projected
    if is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: plain(getattr(value, field.name))
            for field in fields(value)
            if not field.name.startswith("_") and getattr(value, field.name) is not None
        }
    if isinstance(value, (dict, MappingProxyType)):
        return {plain(key): plain(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    return value


__all__ = []
