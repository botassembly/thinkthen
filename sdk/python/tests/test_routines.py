"""Outside-in tests for Tier 1 Routines, dynamic choose, controls, and skipped-entry fix."""

from __future__ import annotations

import json
import os
import warnings
from pathlib import Path
from typing import Any

import pandas as pd
import polars as pl
import pytest
from api_support import backend, client, isolated_environment  # noqa: F401

import thinkthen as tt
import thinkthen.pandas
import thinkthen.polars

pytestmark = pytest.mark.usefixtures("isolated_environment")


def _phi_routine_json(name: str = "dq/phi-leak") -> dict[str, Any]:
    return {
        "schema_version": 1,
        "name": name,
        "description": "Detect identifying personal data in text.",
        "tags": ["dq", "privacy"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": [],
        },
        "distinct": True,
        "step": {
            "question": {
                "function": "decide",
                "question": "Does this text contain identifying patient information?",
                "threshold": {"low": 0.2, "high": 0.8},
                "field": "/text",
            }
        },
    }


def _gated_routine_json(name: str = "dq/claim-audit") -> dict[str, Any]:
    return {
        "schema_version": 1,
        "name": name,
        "description": "Flag records and classify error type only when flagged.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": [],
        },
        "steps": [
            {
                "name": "flag",
                "question": {
                    "function": "decide",
                    "question": "Is this claim unsupported?",
                    "field": "/text",
                },
            },
            {
                "name": "error_class",
                "when": {"step": "flag", "answer": True},
                "question": {
                    "function": "choose",
                    "question": "Which error class best explains the issue?",
                    "choices": ["wrong_concept", "wrong_logic"],
                    "threshold": 0.7,
                    "field": "/text",
                },
            },
        ],
    }


def _filter_routine_json(name: str = "dq/only-flagged") -> dict[str, Any]:
    return {
        "schema_version": 1,
        "name": name,
        "description": "Keep only matching records.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": [],
        },
        "step": {
            "question": {
                "function": "filter",
                "question": "Keep this record?",
                "field": "/text",
            }
        },
    }


def _filter_pipeline_json(name: str = "dq/filter-then-decide") -> dict[str, Any]:
    return {
        "schema_version": 1,
        "name": name,
        "description": "Filter records then decide on surviving rows.",
        "tags": ["dq"],
        "row_cardinality": "filter",
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": [],
        },
        "steps": [
            {
                "name": "keep",
                "question": {
                    "function": "filter",
                    "question": "Keep this record?",
                    "field": "/text",
                },
            },
            {
                "name": "urgent",
                "question": {
                    "function": "decide",
                    "question": "Is this urgent?",
                    "field": "/text",
                },
            },
        ],
    }


def _sha256_prefixed(payload: str) -> str:
    import hashlib

    return "sha256:" + hashlib.sha256(payload.encode("utf-8")).hexdigest()


def _install_xdg_pack(
    pack: str,
    routines: dict[str, dict[str, Any]],
    *,
    lock: bool = True,
    trust: bool = True,
) -> Path:
    root = Path(os.environ["XDG_DATA_HOME"]) / "thinkthen" / "packs" / pack
    locked: dict[str, dict[str, str]] = {}
    for rel, spec in routines.items():
        target = root / f"{rel}.json"
        target.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(spec)
        target.write_text(payload, encoding="utf-8")
        locked[rel] = {
            "path": f"{rel}.json",
            "sha256": _sha256_prefixed(payload),
        }
    lock_payload = json.dumps({"schema_version": 1, "pack": pack, "routines": locked})
    if lock:
        (root / "thinkthen.lock.json").write_text(lock_payload, encoding="utf-8")
    if trust:
        trust_path = Path(os.environ["XDG_CONFIG_HOME"]) / "thinkthen" / "trust.json"
        trust_path.parent.mkdir(parents=True, exist_ok=True)
        existing: dict[str, Any] = (
            json.loads(trust_path.read_text(encoding="utf-8"))
            if trust_path.exists()
            else {"schema_version": 1, "packs": {}}
        )
        existing["packs"][pack] = {
            "origin": "local-test",
            "archive_sha256": "sha256:" + ("0" * 64),
            "lockfile_sha256": _sha256_prefixed(lock_payload),
            "cache_dir": pack,
        }
        trust_path.write_text(json.dumps(existing), encoding="utf-8")
    return root


def test_routine_discovery_load_and_single_record_contract(tmp_path: Path) -> None:
    _install_xdg_pack("std", {"dq/phi-leak": _phi_routine_json()})

    listed = tt.list_routines()
    assert [item.id for item in listed] == ["std:dq/phi-leak"]
    assert tt.list_routines(tag="dq") == listed
    assert tt.list_routines(tag="other") == []

    described = tt.describe_routine("std:dq/phi-leak")
    assert described.id == "std:dq/phi-leak"
    assert described.routine_hash.startswith("sha256:")
    assert described.disclosed_fields == ("/text",)
    assert described.answer_type == "boolean"
    assert described.row_cardinality == "preserve"
    assert described.supports_unsure is True

    routine = tt.Routine.load("std:dq/phi-leak")
    assert routine.id == described.id
    assert routine.routine_hash == described.routine_hash
    assert routine.description == described.description
    assert routine.disclosed_fields == ("/text",)
    assert routine.answer_type == "boolean"
    assert routine.row_cardinality == "preserve"

    replies: list[dict[str, Any]] = [
        {"contains": "Jane Doe", "answer": {"type": "noul", "noul": 0.95}},
        {"contains": "Ambiguous", "answer": {"type": "noul", "noul": 0.50}},
        {
            "contains": "Trigger backend error",
            "status": 503,
            "body": {"error": "unavailable"},
        },
    ]
    with backend(tmp_path, replies) as server, client(server) as selected:
        answered = routine.run("Patient Jane Doe, DOB 1961-04-02", client=selected)
        assert answered.answered is True
        assert answered.unsure is False
        assert answered.answer is True
        assert answered.source.routine_id == "std:dq/phi-leak"
        assert answered.source.routine_hash == routine.routine_hash
        assert answered.source.service_identity is not None
        assert answered.source.service_identity.adapter_path == "/v1/systemone"

        unsure = routine.run("Ambiguous clinical note", client=selected)
        assert unsure.unsure is True
        with pytest.raises(tt.Unsure):
            _ = unsure.answer

        with pytest.raises(tt.Failed) as blank_failure:
            routine.run("   ", client=selected)
        assert blank_failure.value.code == "record.empty"

        with pytest.raises(tt.Failed) as backend_failure:
            routine.run("Trigger backend error", client=selected)
        assert backend_failure.value.code == "backend.status"


def test_routine_security_tier1_nofollow_lockfile_and_capability(
    tmp_path: Path,
) -> None:
    # Default client.call refuses operation=routine without explicit allow_routines=True.
    with tt.Client(backend="stub") as selected:
        with pytest.raises(tt.UsageError) as refused:
            list(selected.call({"operation": "routine", "action": "list"}))
        assert refused.value.code == "usage.not-allowed"

    # Explicit local file draft works without a lockfile.
    local_file = tmp_path / "draft.json"
    local_file.write_text(json.dumps(_phi_routine_json("draft")), encoding="utf-8")
    loaded = tt.Routine.load(local_file)
    assert loaded.id == "local:draft"
    with tt.Client(backend="stub") as selected:
        res = loaded.run("Patient Jane Doe", client=selected)
        assert res.source.routine_id == "local:draft"
        assert res.source.routine_hash == loaded.routine_hash

    # Symlinked routine file is rejected via O_NOFOLLOW.
    symlink_file = tmp_path / "link.json"
    symlink_file.symlink_to(local_file)
    with pytest.raises(tt.SetupError):
        tt.Routine.load(symlink_file)

    # Shell step in routine JSON is refused at Tier 1 admission.
    shell_routine = tmp_path / "bad-shell.json"
    shell_routine.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "name": "bad/shell",
                "description": "Disallowed shell step.",
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"shell": ["echo", "nope"]},
            }
        ),
        encoding="utf-8",
    )
    with pytest.raises(tt.UsageError):
        tt.Routine.load(shell_routine)

    # Tampered locked pack file is rejected.
    pack_dir = _install_xdg_pack("std", {"dq/phi-leak": _phi_routine_json()})
    tampered = _phi_routine_json()
    tampered["description"] = "Tampered after locking."
    (pack_dir / "dq" / "phi-leak.json").write_text(
        json.dumps(tampered), encoding="utf-8"
    )
    with pytest.raises(tt.SetupError):
        tt.Routine.load("std:dq/phi-leak")


def test_routine_trust_boundary_fail_closed_and_toctou_pinning(
    tmp_path: Path,
) -> None:
    # 1. Unapproved pack dropped in XDG_DATA_HOME/thinkthen/packs is ignored/refused.
    _install_xdg_pack(
        "untrusted", {"dq/phi-leak": _phi_routine_json()}, lock=True, trust=False
    )
    # Pack placed in XDG_CACHE_HOME or an arbitrary XDG_DATA_HOME/thinkthen/routines folder is never scanned.
    cache_pack = (
        Path(os.environ["XDG_CACHE_HOME"]) / "thinkthen" / "packs" / "cached_rogue"
    )
    (cache_pack / "dq").mkdir(parents=True, exist_ok=True)
    (cache_pack / "dq" / "phi-leak.json").write_text(
        json.dumps(_phi_routine_json()), encoding="utf-8"
    )
    data_pack = Path(os.environ["XDG_DATA_HOME"]) / "thinkthen" / "routines" / "rogue"
    (data_pack / "dq").mkdir(parents=True, exist_ok=True)
    (data_pack / "dq" / "phi-leak.json").write_text(
        json.dumps(_phi_routine_json()), encoding="utf-8"
    )
    assert tt.list_routines() == []
    with pytest.raises(tt.UsageError):
        tt.Routine.load("untrusted:dq/phi-leak")
    with pytest.raises(tt.UsageError):
        tt.Routine.load("cached_rogue:dq/phi-leak")
    with pytest.raises(tt.UsageError):
        tt.Routine.load("rogue:dq/phi-leak")

    # 2. Trusted pack missing thinkthen.lock.json fails closed.
    pack_dir = _install_xdg_pack(
        "std", {"dq/phi-leak": _phi_routine_json()}, lock=False, trust=True
    )
    with pytest.raises(tt.SetupError):
        tt.Routine.load("std:dq/phi-leak")

    # 3. Trusted pack with tampered thinkthen.lock.json fails closed.
    (pack_dir / "thinkthen.lock.json").write_text(
        json.dumps({"schema_version": 1, "pack": "std", "routines": {}}),
        encoding="utf-8",
    )
    with pytest.raises(tt.SetupError):
        tt.Routine.load("std:dq/phi-leak")

    # 4. Intermediate symlinked subdirectory inside a pack fails closed.
    outside = tmp_path / "outside"
    outside.mkdir()
    outside_file = outside / "phi-leak.json"
    outside_payload = json.dumps(_phi_routine_json())
    outside_file.write_text(outside_payload, encoding="utf-8")
    symlink_pack = Path(os.environ["XDG_DATA_HOME"]) / "thinkthen" / "packs" / "sym"
    symlink_pack.mkdir(parents=True, exist_ok=True)
    (symlink_pack / "dq").symlink_to(outside)
    sym_lock_payload = json.dumps(
        {
            "schema_version": 1,
            "pack": "sym",
            "routines": {
                "dq/phi-leak": {
                    "path": "dq/phi-leak.json",
                    "sha256": _sha256_prefixed(outside_payload),
                }
            },
        }
    )
    (symlink_pack / "thinkthen.lock.json").write_text(
        sym_lock_payload, encoding="utf-8"
    )
    trust_path = Path(os.environ["XDG_CONFIG_HOME"]) / "thinkthen" / "trust.json"
    trust_path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "packs": {
                    "sym": {
                        "origin": "local-test",
                        "archive_sha256": "sha256:" + ("0" * 64),
                        "lockfile_sha256": _sha256_prefixed(sym_lock_payload),
                        "cache_dir": "sym",
                    }
                },
            }
        ),
        encoding="utf-8",
    )
    with pytest.raises(tt.SetupError):
        tt.Routine.load("sym:dq/phi-leak")

    # 5. Dangling trust.json symlink fails closed on routine calls,
    #    but Client(allow_routines=True) does NOT scan disk for unrelated calls.
    trust_path.unlink()
    trust_path.symlink_to(tmp_path / "does-not-exist.json")
    with pytest.raises(tt.SetupError):
        tt.list_routines()
    with tt.Client(backend="stub", allow_routines=True) as selected:
        assert selected.decide("Ready?", "sample").answered is True
        assert list(selected.call({"operation": "describe"}))

    # 6. TOCTOU hash pinning: mutating a local draft after Routine.load fails closed
    #    before contacting the backend.
    local_draft = tmp_path / "toctou-draft.json"
    local_draft.write_text(json.dumps(_phi_routine_json("draft")), encoding="utf-8")
    loaded = tt.Routine.load(local_draft)
    mutated = _phi_routine_json("draft")
    mutated["description"] = "Mutated after load."
    local_draft.write_text(json.dumps(mutated), encoding="utf-8")
    with (
        backend(tmp_path, [{"answer": {"type": "noul", "noul": 0.9}}]) as server,
        client(server) as selected,
    ):
        with pytest.raises(tt.SetupError):
            loaded.run("Patient Jane Doe", client=selected)
        assert server.count() == 0


def test_routine_tilde_path_and_wrong_input_guards() -> None:
    import asyncio

    # 1. "~/..." expands against HOME cleanly.
    home_file = Path(os.environ["HOME"]) / "home-draft.json"
    home_file.write_text(json.dumps(_phi_routine_json("home-draft")), encoding="utf-8")
    loaded = tt.Routine.load("~/home-draft.json")
    assert loaded.id == "local:home-draft"
    with tt.Client(backend="stub") as selected:
        res = loaded.run("Patient Jane Doe", client=selected)
        assert res.source.routine_id == "local:home-draft"
        assert res.source.routine_hash == loaded.routine_hash

    # 2. Passing pandas/Polars DataFrame or Series to Routine.run / run_stream raises TypeError.
    pd_df = pd.DataFrame({"text": ["hello"]})
    pl_df = pl.DataFrame({"text": ["hello"]})
    bad_inputs: tuple[Any, ...] = (pd_df, pd_df["text"], pl_df, pl_df["text"])
    for bad in bad_inputs:
        with pytest.raises(TypeError, match=r"\.thinkthen\.run"):
            loaded.run(bad)
        with pytest.raises(TypeError, match=r"\.thinkthen\.run"):
            loaded.run_stream(bad)

    # 3. Passing AsyncClient to sync routine.run raises TypeError.
    async_client = tt.AsyncClient(backend="stub")
    bad_client: Any = async_client
    try:
        with pytest.raises(TypeError, match=r"thinkthen\.Client"):
            loaded.run("hello", client=bad_client)
    finally:
        asyncio.run(async_client.aclose())


def test_routine_rule_step_exposes_rule_metadata_and_source(tmp_path: Path) -> None:
    replies: list[dict[str, Any]] = [
        {"contains": "Side?", "probability": 0.92},
        {"contains": "Main?", "probability": 0.10},
    ]
    with backend(tmp_path, replies) as server, client(server) as selected:
        probe = selected.decide("Main?", "body")
        assert probe.source.service_identity is not None
        form = tt.AnnotateQuestion(
            {
                "main": tt.DecideQuestion("Main?", field="/text"),
                "side": tt.DecideQuestion("Side?", field="/text"),
            }
        )
        asked = selected.annotate(form, {"text": "body"})
        rule_spec = {
            "version": 2,
            "question_identity": asked.source.question_identity,
            "backend": "systemone",
            "model": asked.source.model,
            "service_identity": {
                "adapter_path": probe.source.service_identity.adapter_path,
                "address_digest": probe.source.service_identity.address_digest,
                "model": probe.source.service_identity.model,
            },
            "main_question": "main",
            "strength": 1.0,
            "intercept": -3.0,
            "weights": {"main": 0.0, "side": 0.0},
            "question": json.loads(form._definition),
            "hard_stops": [
                {
                    "question": "side",
                    "polarity": "yes",
                    "min_probability": 0.85,
                    "outcome": True,
                    "reason": "side_override",
                }
            ],
        }
        routine_path = tmp_path / "rule-check.json"
        routine_path.write_text(
            json.dumps(
                {
                    "schema_version": 1,
                    "name": "dq/rule-check",
                    "description": "Rule step with hard stop.",
                    "input": {
                        "text_field": "/text",
                        "required_fields": ["/text"],
                    },
                    "step": {"rule": rule_spec},
                }
            ),
            encoding="utf-8",
        )
        routine = tt.Routine.load(routine_path)
        assert routine.service_identity is not None
        assert routine.service_identity.model == asked.source.model
        row = routine.run("sample text", client=selected)
        assert row.answer is True
        assert row.probability is None
        assert row.rule is not None
        assert row.rule.triggered_hard_stops == ("side_override",)
        assert row.source.routine_hash == routine.routine_hash
        assert row.source.service_identity == routine.service_identity


@pytest.mark.parametrize("library", ["pandas", "polars"])
def test_gated_two_step_routine_skipped_entries_stay_na_not_parent_status(
    tmp_path: Path, library: str
) -> None:
    _install_xdg_pack("std", {"dq/claim-audit": _gated_routine_json()})
    records = {
        "id": ["r1", "r2", "r3", "r4"],
        "clinical_note": ["Flagged note", "Flagged unsure", "Clean note", None],
    }
    frame: Any = (
        pd.DataFrame(records, index=["dup", "dup", "clean", "last"])
        if library == "pandas"
        else pl.DataFrame(records)
    )
    replies: list[dict[str, Any]] = [
        {
            "contains": "Flagged unsure",
            "criterion": "wrong_logic",
            "distribution": {"wrong_concept": 0.55, "wrong_logic": 0.45},
        },
        {
            "contains": "Flagged note",
            "criterion": "wrong_logic",
            "distribution": {"wrong_concept": 0.1, "wrong_logic": 0.9},
        },
        {"contains": "Flagged note", "answer": {"type": "noul", "noul": 0.92}},
        {"contains": "Flagged unsure", "answer": {"type": "noul", "noul": 0.91}},
        {"contains": "Clean note", "answer": {"type": "noul", "noul": 0.08}},
    ]
    with backend(tmp_path, replies) as server, client(server) as selected:
        details = frame.thinkthen.run(
            "std:dq/claim-audit",
            field="/clinical_note",
            client=selected,
            details=True,
        )
        assert len(details) == 4
        assert server.count() == 5
        assert details["position"].to_list() == [1, 2, 3, 4]
        assert details["status"].to_list() == [
            "answered",
            "answered",
            "answered",
            "failed",
        ]
        assert details["flag_status"].to_list() == [
            "answered",
            "answered",
            "answered",
            "failed",
        ]
        assert details["flag"].to_list()[:3] == [True, True, False]

        # Row 1 ran error_class -> answered;
        # Row 2 ran error_class -> unsure (below threshold 0.7);
        # Row 3 SKIPPED error_class -> NA/None (NOT "answered"!);
        # Row 4 failed at parent projection -> inherits "failed".
        ec_vals = details["error_class"].to_list()
        ec_status = details["error_class_status"].to_list()
        ec_prob = details["error_class_probability"].to_list()
        ec_err = details["error_class_error_code"].to_list()

        assert ec_vals[0] == "wrong_logic"
        assert ec_status[0] == "answered"
        assert ec_prob[0] == pytest.approx(0.9)

        assert ec_vals[1] is None or pd.isna(ec_vals[1])
        assert ec_status[1] == "unsure"

        assert ec_vals[2] is None or pd.isna(ec_vals[2])
        assert ec_status[2] is None or pd.isna(ec_status[2]), (
            f"skipped step inherited parent status: {ec_status[2]!r}"
        )
        assert ec_prob[2] is None or pd.isna(ec_prob[2])
        assert ec_err[2] is None or pd.isna(ec_err[2])

        assert ec_vals[3] is None or pd.isna(ec_vals[3])
        assert ec_status[3] == "failed"
        assert ec_err[3] == "record.missing"

        if library == "pandas":
            assert details.index.equals(frame.index)
            assert details["source"].iloc[0].routine_id == "std:dq/claim-audit"
            assert details["source"].iloc[0].routine_hash.startswith("sha256:")
        else:
            src0 = details["source"].to_list()[0]
            assert src0["routine_id"] == "std:dq/claim-audit"
            assert src0["routine_hash"].startswith("sha256:")

    # Plain coerced call preserves failures() and 1-to-1 row alignment.
    with backend(tmp_path, replies) as server, client(server) as selected:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            plain = frame.thinkthen.run(
                "std:dq/claim-audit",
                field="/clinical_note",
                client=selected,
                errors="coerce",
            )
        assert any(issubclass(w.category, tt.FailedRowsWarning) for w in caught)
        assert len(plain) == 4
        assert plain["flag"].to_list()[:3] == [True, True, False]
        assert plain["error_class"].to_list()[0] == "wrong_logic"
        assert plain["error_class"].to_list()[1] is None or pd.isna(
            plain["error_class"].to_list()[1]
        )
        assert plain["error_class"].to_list()[2] is None or pd.isna(
            plain["error_class"].to_list()[2]
        )
        failures = plain.thinkthen.failures()
        assert failures["position"].to_list() == [4]
        assert failures["error_code"].to_list() == ["record.missing"]


@pytest.mark.parametrize("library", ["pandas", "polars"])
def test_filter_routine_returns_filtered_frame_with_original_ids(
    tmp_path: Path, library: str
) -> None:
    _install_xdg_pack(
        "std",
        {
            "dq/only-flagged": _filter_routine_json(),
            "dq/filter-then-decide": _filter_pipeline_json(),
        },
    )
    records = {
        "id": ["id-10", "id-20", "id-30"],
        "clinical_note": ["keep first", "drop second", "keep third"],
    }
    frame: Any = (
        pd.DataFrame(records, index=["a", "b", "c"])
        if library == "pandas"
        else pl.DataFrame(records)
    )
    replies: list[dict[str, Any]] = [
        {"contains": "keep first", "answer": {"type": "noul", "noul": 0.9}},
        {"contains": "drop second", "answer": {"type": "noul", "noul": 0.1}},
        {"contains": "keep third", "answer": {"type": "noul", "noul": 0.85}},
    ]
    with backend(tmp_path, replies) as server, client(server) as selected:
        filtered = frame.thinkthen.run(
            "std:dq/only-flagged", field="/clinical_note", client=selected
        )
        assert filtered["id"].to_list() == ["id-10", "id-30"]
        assert filtered["clinical_note"].to_list() == ["keep first", "keep third"]
        if library == "pandas":
            assert filtered.index.tolist() == ["a", "c"]

    pipeline_replies: list[dict[str, Any]] = [
        {"contains": "drop second", "answer": {"type": "noul", "noul": 0.1}},
        {"contains": "Keep this record?", "answer": {"type": "noul", "noul": 0.9}},
        {"contains": "keep first", "answer": {"type": "noul", "noul": 0.95}},
        {"contains": "keep third", "answer": {"type": "noul", "noul": 0.15}},
    ]
    with backend(tmp_path, pipeline_replies) as server, client(server) as selected:
        piped = frame.thinkthen.run(
            "std:dq/filter-then-decide", field="/clinical_note", client=selected
        )
        assert piped["position"].to_list() == [1, 3]
        assert piped["answer"].to_list() == [True, False]
        if library == "pandas":
            assert piped["id"].tolist() == ["id-10", "id-30"]
            assert piped.index.tolist() == ["a", "c"]
        else:
            assert [item["string"] for item in piped["id"].to_list()] == [
                "id-10",
                "id-30",
            ]

    # Zero surviving rows preserve exact schema for both single-step filter
    # and filter -> decide pipeline.
    drop_all_replies: list[dict[str, Any]] = [
        {"answer": {"type": "noul", "noul": 0.05}},
    ]
    with backend(tmp_path, drop_all_replies) as server, client(server) as selected:
        empty_filtered = frame.thinkthen.run(
            "std:dq/only-flagged", field="/clinical_note", client=selected
        )
        assert len(empty_filtered) == 0
        assert list(empty_filtered.columns) == ["id", "clinical_note"]

        empty_piped = frame.thinkthen.run(
            "std:dq/filter-then-decide", field="/clinical_note", client=selected
        )
        assert len(empty_piped) == 0
        assert list(empty_piped.columns) == ["position", "id", "answer"]
        if library == "pandas":
            assert str(empty_piped["position"].dtype) == "Int64"
            assert str(empty_piped["answer"].dtype) == "boolean"
        else:
            assert empty_piped.schema["position"] == pl.Int64
            assert empty_piped.schema["answer"] == pl.Boolean


@pytest.mark.parametrize("library", ["pandas", "polars"])
def test_dynamic_choose_batches_heterogeneous_candidates_and_handles_errors(
    tmp_path: Path, library: str
) -> None:
    data = {
        "id": ["c1", "c2", "c3"],
        "text": ["chest pain", "rash on arm", "malformed row"],
        "candidates": [
            ["cardiology", "neurology"],
            ["dermatology", "orthopedics", "pediatrics"],
            ["dup", "dup"],
        ],
    }
    frame: Any = pd.DataFrame(data) if library == "pandas" else pl.DataFrame(data)
    replies: list[dict[str, Any]] = [
        {
            "criterion": "cardiology",
            "distribution": {"cardiology": 0.9, "neurology": 0.05, "other": 0.05},
        },
        {
            "criterion": "dermatology",
            "distribution": {
                "dermatology": 0.85,
                "orthopedics": 0.05,
                "pediatrics": 0.05,
                "other": 0.05,
            },
        },
    ]
    # errors="raise" (default) raises tt.Failed with outcomes retained.
    with backend(tmp_path, replies) as server, client(server) as selected:
        with pytest.raises(tt.Failed) as failure:
            frame.thinkthen.choose(
                "Which specialty fits?",
                field="/text",
                choices_field="/candidates",
                none_of_the_above="other",
                client=selected,
            )
        assert failure.value.outcomes["status"].to_list() == [
            "answered",
            "answered",
            "failed",
        ]
        assert server.count() == 2

    # errors="coerce" returns string dtype (NOT categorical/Enum) + failures().
    with backend(tmp_path, replies) as server, client(server) as selected:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            answers = frame.thinkthen.choose(
                "Which specialty fits?",
                field="/text",
                choices_field="/candidates",
                none_of_the_above="other",
                client=selected,
                errors="coerce",
            )
        assert any(issubclass(w.category, tt.FailedRowsWarning) for w in caught)
        if library == "pandas":
            assert str(answers.dtype) == "string"
        else:
            assert answers.dtype == pl.String
        vals = answers.to_list()
        assert vals[0] == "cardiology"
        assert vals[1] == "dermatology"
        assert vals[2] is None or pd.isna(vals[2])
        failures = answers.thinkthen.failures()
        assert failures["position"].to_list() == [3]

    # Single-record dynamic choose works through ChooseQuestion and client.choose,
    # including {"name", "description"} candidate objects.
    with backend(tmp_path, [replies[0]]) as server, client(server) as selected:
        q = tt.ChooseQuestion(
            "Which specialty fits?",
            field="/text",
            choices_field="/candidates",
            none_of_the_above={"name": "other", "description": "none match"},
        )
        row = selected.choose(
            q,
            {
                "text": "chest pain",
                "candidates": [
                    {"name": "cardiology", "description": "heart conditions"},
                    {"name": "neurology", "description": "nervous system"},
                ],
            },
        )
        assert row.answer == "cardiology"


def test_execution_controls_distinct_max_asks_and_timeout(tmp_path: Path) -> None:
    # timeout maps to attempt_timeout on client settings; conflicting with retry.attempt_timeout raises.
    with tt.Client(backend="stub", timeout=15.0) as selected:
        assert selected.settings.retry.attempt_timeout == 15.0
    with pytest.raises(tt.UsageError):
        tt.Client(
            backend="stub",
            timeout=15.0,
            retry=tt.RetryPolicy(attempt_timeout=30.0),
        )

    # distinct deduplicates repeated records so only 1 backend request is sent.
    replies = [{"answer": {"type": "noul", "noul": 0.9}}]
    with backend(tmp_path, replies) as server, client(server) as selected:
        rows = selected.decide_stream(
            "Ready?",
            ["same text", "same text", "same text"],
            distinct="exact",
        ).to_list()
        assert [row.answer for row in rows] == [True, True, True]
        assert server.count() == 1

    # max_asks_per_record caps asks per record cleanly.
    with tt.Client(backend="stub") as selected:
        with pytest.raises(tt.Failed) as capped:
            selected.tag(
                "Which labels?",
                "body",
                labels=["a", "b", "c"],
                max_asks_per_record=1,
            )
        assert capped.value.code == "record.too-large"


def test_routine_loads_from_xdg_data_home_not_cache() -> None:
    pack_dir = _install_xdg_pack("std", {"dq/phi-leak": _phi_routine_json()})
    assert pack_dir == Path(os.environ["XDG_DATA_HOME"]) / "thinkthen" / "packs" / "std"
    assert not (Path(os.environ["XDG_CACHE_HOME"]) / "thinkthen" / "packs").exists()

    routine = tt.Routine.load("std:dq/phi-leak")
    assert routine.id == "std:dq/phi-leak"
    with tt.Client(backend="stub") as selected:
        result = routine.run("Patient Jane Doe", client=selected)
        assert result.source.routine_id == "std:dq/phi-leak"
        assert result.source.routine_hash == routine.routine_hash


def test_multi_step_routine_request_limit_keeps_finished_rows(tmp_path: Path) -> None:
    _install_xdg_pack("std", {"dq/claim-audit": _gated_routine_json()})
    routine = tt.Routine.load("std:dq/claim-audit")
    replies: list[dict[str, Any]] = [
        {
            "criterion": "wrong_logic",
            "distribution": {"wrong_concept": 0.9, "wrong_logic": 0.1},
        },
        {"answer": {"type": "noul", "noul": 0.95}},
    ]
    records = [f"Claim record {i}" for i in range(6)]
    with (
        backend(tmp_path, replies) as server,
        client(server, max_requests=8) as selected,
    ):
        collected: list[Any] = []
        with (
            pytest.raises(tt.SetupError) as limit_error,
            routine.run_stream(records, client=selected) as rows,
        ):
            collected.extend(rows)
        assert limit_error.value.code == "local.request-limit"
        assert server.count() == 8
        assert len(collected) == 2
        positions = [row.position for row in collected]
        assert 1 <= positions[0] < positions[1] <= 6
        for row in collected:
            assert row.answered is True
            assert row.answer["flag"].answered is True
            assert row.answer["flag"].answer is True
            assert row.answer["error_class"].answered is True
            assert row.answer["error_class"].answer == "wrong_concept"
