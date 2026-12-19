"""The general call runs any operation, and a fitted rule answers like its function."""

from __future__ import annotations

import _thread
import asyncio
import concurrent.futures
import itertools
import json
import threading
import time
from collections.abc import AsyncIterator, Callable
from pathlib import Path
from typing import Any

import pytest

import thinkthen as tt
from thinkthen import aio

QUESTIONS = {"refund": tt.DecideQuestion("Refund?"), "late": tt.DecideQuestion("Late?")}
RECORDS = ["Please refund my order.", "The parcel is late."]


def test_describe_names_the_operations_with_or_without_a_client() -> None:
    report = tt.describe()
    # The core owns the list; the layer passes it on whole.
    assert report["operations"]
    with tt.Client(backend="stub") as selected:
        assert list(selected.call({"operation": "describe"})) == [report]


def test_an_ask_through_call_gives_the_rows_a_typed_call_gives() -> None:
    request = {
        "operation": "ask",
        "question": {"function": "decide", "question": "Ready?"},
        "records": RECORDS[:1],
    }
    with tt.Client(backend="stub") as selected:
        called = list(selected.call(request, RECORDS[1:]))
        typed = selected.decide_stream("Ready?", RECORDS).to_list()
    assert [row["position"] for row in called] == [1, 2]
    assert [row["answer"] for row in called] == [row.answer for row in typed]


def test_the_async_general_call_gives_what_the_sync_call_gives() -> None:
    request = {
        "operation": "ask",
        "question": {"function": "decide", "question": "Ready?"},
        "records": RECORDS[:1],
    }
    with tt.Client(backend="stub") as selected:
        expected = list(selected.call(request, RECORDS[1:]))

    async def later() -> AsyncIterator[str]:
        yield RECORDS[1]

    async def run() -> tuple[list[Any], list[Any]]:
        async with tt.AsyncClient(backend="stub") as selected:
            async with selected.call(request, later()) as stream:
                called = [row async for row in stream]
            described = [
                value
                async for value in aio.call({"operation": "describe"}, client=selected)
            ]
        return called, described

    called, described = asyncio.run(run())
    assert [row["position"] for row in called] == [1, 2]
    assert [row["answer"] for row in called] == [row["answer"] for row in expected]
    assert described == [tt.describe()]


def test_an_async_general_call_cancelled_before_its_first_read_stops() -> None:
    request = {
        "operation": "ask",
        "question": {"function": "decide", "question": "Ready?"},
        "records": RECORDS,
    }
    with tt.Client(backend="stub") as selected:
        stream = selected.call(request)
        stream.cancel()
        with pytest.raises(tt.Cancelled):
            next(stream)

    async def run() -> None:
        async with tt.AsyncClient(backend="stub") as selected:
            started = selected.call(request)
            started.cancel()
            with pytest.raises(tt.Cancelled):
                await anext(started)

    asyncio.run(run())


def _service_identity(selected: tt.Client, model: str | None = None) -> dict[str, Any]:
    probe = next(
        selected.call(
            {
                "operation": "ask",
                "question": {"function": "decide", "question": "Ready?"},
                "records": [RECORDS[0]],
            }
        )
    )
    identity = dict(probe["source"]["service_identity"])
    if model is not None:
        identity["model"] = model
    return identity


def rule(
    selected: tt.Client,
    intercept: float,
    model: str | None = None,
    hard_stops: list[dict[str, Any]] | None = None,
) -> tt.Rule:
    form = tt.AnnotateQuestion(QUESTIONS)
    asked = selected.annotate(form, RECORDS[0])
    payload: dict[str, Any] = {
        "version": 2,
        "question_identity": asked.source.question_identity,
        "backend": "stub",
        "model": model or asked.source.model,
        "service_identity": _service_identity(selected, model),
        "main_question": "refund",
        "strength": 1.0,
        "intercept": intercept,
        "weights": {"refund": 0.0, "late": 0.0},
        "question": json.loads(form._definition),
    }
    if hard_stops is not None:
        payload["hard_stops"] = hard_stops
    return tt.Rule(payload)


@pytest.mark.parametrize("intercept", [3.0, -3.0])
def test_a_fitted_rule_answers_through_call_and_through_decide(
    intercept: float,
) -> None:
    with tt.Client(backend="stub") as selected:
        fitted = rule(selected, intercept)
        request = {"operation": "ask", "rule": fitted._rule, "records": RECORDS}
        called = list(selected.call(request))
        typed = selected.decide_stream(fitted, RECORDS).to_list()
        single = selected.decide(fitted, RECORDS[0])

    def shown(row: dict[str, Any]) -> tuple[Any, ...]:
        return (row["function"], row["position"], row["status"], row["answer"])

    expected = [("decide", position, "answered", intercept > 0) for position in (1, 2)]
    assert [shown(row) for row in called] == expected
    assert [shown(row.to_dict()) for row in typed] == expected
    assert shown(single.to_dict()) == expected[0]
    assert {row["source"]["question_identity"] for row in called} == {
        row.source.question_identity for row in typed
    }


def test_a_fitted_rule_emits_rule_field_and_decodes_hard_stop() -> None:
    with tt.Client(backend="stub") as selected:
        # Stub always returns P(yes) == 0.75 for decide questions, so min_probability 0.5 triggers.
        fitted = rule(
            selected,
            -3.0,
            hard_stops=[
                {
                    "question": "late",
                    "polarity": "yes",
                    "min_probability": 0.5,
                    "outcome": True,
                    "reason": "late_override",
                }
            ],
        )
        called = list(
            selected.call(
                {"operation": "ask", "rule": fitted._rule, "records": [RECORDS[0]]}
            )
        )
        typed = selected.decide(fitted, RECORDS[0])
    row = called[0]
    assert row["status"] == "answered"
    assert row["answer"] is True
    assert "probability" not in row
    assert "detail" not in row
    assert row["rule"]["triggered_hard_stops"] == ["late_override"]
    assert typed.answer is True
    assert typed.probability is None


def test_a_v1_rule_is_refused_with_refit_guidance() -> None:
    with tt.Client(backend="stub") as selected:
        v1 = dict(rule(selected, 1.0)._rule)
        v1["version"] = 1
        v1.pop("service_identity", None)
        with pytest.raises(tt.UsageError) as raised:
            selected.decide(tt.Rule(v1), RECORDS[0])
    assert raised.value.code == "usage.question"
    assert "refit this rule" in str(raised.value).lower()


def test_a_rule_fitted_for_another_model_is_refused(tmp_path: Path) -> None:
    with tt.Client(backend="stub") as selected:
        path = tmp_path / "rule.json"
        path.write_text(json.dumps(rule(selected, 1.0, "other-model")._rule))
        with pytest.raises(tt.UsageError) as raised:
            selected.decide(tt.Rule.load(path), RECORDS[0])
    assert raised.value.code == "usage.question"
    assert "other-model" in str(raised.value)


def test_a_yes_no_rule_is_refused_by_choose() -> None:
    with tt.Client(backend="stub") as selected:
        fitted = rule(selected, 1.0)
        with pytest.raises(tt.UsageError) as raised:
            selected.choose(fitted, RECORDS[0])
    assert raised.value.code == "usage.option"


def test_a_name_beside_a_rule_is_refused_by_the_core() -> None:
    with tt.Client(backend="stub") as selected:
        fitted = rule(selected, 1.0)
        with pytest.raises(tt.UsageError) as raised:
            selected.decide(fitted, RECORDS[0], name="refund")
    assert raised.value.code == "usage.question"
    assert "name" in str(raised.value)


TEAMS = ["billing", "shipping", "returns"]


def choice_rule(selected: tt.Client, favoured: str) -> tt.Rule:
    """A choice rule whose intercepts alone pick ``favoured`` for every record."""
    form = tt.AnnotateQuestion(
        {"team": tt.ChooseQuestion("Which team?", choices=TEAMS), **QUESTIONS}
    )
    asked = selected.annotate(form, RECORDS[0])
    return tt.Rule(
        {
            "version": 2,
            "question_identity": asked.source.question_identity,
            "backend": "stub",
            "model": asked.source.model,
            "service_identity": _service_identity(selected),
            "main_question": "team",
            "strength": 1.0,
            "choices": {
                team: {
                    "intercept": 10.0 if team == favoured else 0.0,
                    "main": dict.fromkeys(sorted(TEAMS), 0.0),
                    "side": dict.fromkeys(sorted(QUESTIONS), 0.0),
                }
                for team in TEAMS
            },
            "question": json.loads(form._definition),
        }
    )


@pytest.mark.parametrize("favoured", ["billing", "returns"])
def test_a_choice_rule_chooses_through_choose_and_decide_refuses_it(
    favoured: str,
) -> None:
    with tt.Client(backend="stub") as selected:
        fitted = choice_rule(selected, favoured)
        chosen = selected.choose_stream(fitted, RECORDS).to_list()
        single = selected.choose(fitted, RECORDS[0])
        with pytest.raises(tt.UsageError) as raised:
            selected.decide(fitted, RECORDS[0])
    assert [(row.function, row.answer) for row in chosen] == [
        (tt.Function.CHOOSE, favoured)
    ] * len(RECORDS)
    assert single.answer == favoured
    assert raised.value.code == "usage.option"


def test_a_kept_only_filter_through_call_lists_failed_rows_in_its_error() -> None:
    request = {
        "operation": "ask",
        "kept_only": True,
        "question": {"function": "filter", "question": "Ready?"},
        "records": [None, "ready"],
    }
    with tt.Client(backend="stub") as selected, pytest.raises(tt.Failed) as raised:
        list(selected.call(request))
    assert raised.value.code == "record.missing"
    assert [row["position"] for row in raised.value.rows] == [1]


def ticks_while(work: Callable[[], None]) -> tuple[float, float]:
    """How long ``work`` took, and the longest stretch in which another Python
    thread could not run during it."""
    stop = threading.Event()
    ticks: list[float] = []

    def count() -> None:
        while not stop.is_set():
            ticks.append(time.monotonic())
            time.sleep(0.001)

    counter = threading.Thread(target=count)
    counter.start()
    try:
        begun = time.monotonic()
        work()
        ended = time.monotonic()
    finally:
        stop.set()
        counter.join()
    inside = [begun, *(tick for tick in ticks if begun <= tick <= ended), ended]
    longest = max(later - earlier for earlier, later in itertools.pairwise(inside))
    return ended - begun, longest


def test_closing_a_call_whose_audit_still_runs_lets_other_threads_run() -> None:
    with tt.Client(backend="stub") as selected:
        sample = selected.decide("Ready?", "ready")
        count = 100_000
        source = {
            "question_identity": sample.source.question_identity,
            "backend": "stub",
            "model": sample.source.model,
        }
        request = {
            "operation": "audit",
            "manifest": {
                "version": 1,
                "question": {"function": "decide", "question": "Ready?"},
                "name": None,
                "question_identity": sample.source.question_identity,
                "function": "decide",
                "backend": "stub",
                "model": sample.source.model,
                "input_representation": "text/v1",
                "offset_unit": "utf8",
                "expected_cases": list(range(1, count + 1)),
            },
            "rows": [
                {
                    "function": "decide",
                    "position": case,
                    "id": case,
                    "source": source,
                    "status": "answered",
                    "answer": True,
                    "probability": 0.9,
                }
                for case in range(1, count + 1)
            ],
            "key": [
                {
                    "case_id": case,
                    "question_identity": sample.source.question_identity,
                    "gold": case % 2 == 0,
                }
                for case in range(1, count + 1)
            ],
        }
        stream = selected.call(request)
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            reading = pool.submit(list, stream)
            # The client counts the audit once it runs, after the request is read.
            deadline = time.monotonic() + 120
            while selected.usage.active_calls == 0:
                assert not reading.done(), "the read ended before the audit ran"
                assert time.monotonic() < deadline, "the audit did not start"
                time.sleep(0.005)

            def interrupted() -> None:
                # The audit cannot stop part way, but the cancel ends the read and the
                # free returns at once.
                stream.cancel()
                with pytest.raises(tt.Cancelled):
                    reading.result()

            took, longest = ticks_while(interrupted)
    print(
        f"closing a busy audit took {took:.3f}s; another thread stalled {longest:.3f}s"
    )
    # The audit outlasts the cancel, and the close did not wait for it.
    assert took < 0.5
    assert longest < 0.25


LABEL_IDENTITY = "412d339ee3dcd74240cb3957a0c0813c09048b3387624d020454c8035678cb2c"


def parcel_experiment(folder: Path, evaluation: object) -> Path:
    """Forty labelled parcels, two questions and eight held out, scored by `evaluation`."""
    main = "Is the parcel ready to ship?"
    (folder / "records.jsonl").write_text(
        "".join(
            json.dumps({"id": case, "text": f"Parcel {case}"}) + "\n"
            for case in range(1, 41)
        )
    )
    # The labels key the main question's meaning, as the review sheet writes it.
    (folder / "labels.jsonl").write_text(
        "".join(
            json.dumps(
                {
                    "case_id": case,
                    "question_identity": LABEL_IDENTITY,
                    "gold": case % 2 == 0,
                }
            )
            + "\n"
            for case in range(1, 41)
        )
    )
    spec = folder / "spec.json"
    spec.write_text(
        json.dumps(
            {
                "main": "ready",
                "questions": {
                    "ready": {"function": "decide", "question": main},
                    "checked": {"function": "decide", "question": "Was it checked?"},
                },
                "field": "/text",
                "records": "records.jsonl",
                "labels": "labels.jsonl",
                "split": {"held_out": list(range(33, 41))},
                "eval": evaluation,
            }
        )
    )
    return spec


def test_an_online_experiment_returns_its_report_and_its_client_closes(
    tmp_path: Path,
) -> None:
    request = {
        "operation": "experiment",
        "action": "run",
        "spec": str(parcel_experiment(tmp_path, "audit")),
    }
    outcome: list[object] = []

    def run() -> None:
        try:
            with tt.Client(backend="stub") as selected:
                outcome.extend(selected.call(request))
        except Exception as error:  # noqa: BLE001 - the test thread reports it
            outcome.append(error)

    worker = threading.Thread(target=run, daemon=True)
    worker.start()
    # The experiment waits only for its own requests, so it and the close both return.
    worker.join(60)
    assert not worker.is_alive(), "the experiment or the client's close did not return"
    [report] = outcome
    assert isinstance(report, dict), report
    assert report["kind"] == "thinkthen.experiment/1"
    assert (report["asked"], report["reused"]) == (32, 0)


def test_an_interrupt_stops_a_held_open_experiment_promptly(tmp_path: Path) -> None:
    started = tmp_path / "started"
    spec = parcel_experiment(
        tmp_path,
        {
            "program": ["sh", "-c", f"cat >/dev/null; : > '{started}'; sleep 600"],
            "timeout_ms": 20000,
        },
    )
    request = {
        "operation": "experiment",
        "action": "run",
        "spec": str(spec),
        "allow_shell": True,
    }
    interrupted_at: list[float] = []

    def interrupt() -> None:
        # Interrupt once the program runs, as Ctrl-C would.
        while not started.exists():
            time.sleep(0.01)
        interrupted_at.append(time.monotonic())
        _thread.interrupt_main()

    with tt.Client(backend="stub", allow_shell=True) as selected:
        threading.Thread(target=interrupt, daemon=True).start()
        # The layer reports an interrupt as a cancelled call.
        with pytest.raises(tt.Cancelled):
            list(selected.call(request))
        returned = time.monotonic()
    took = returned - interrupted_at[0]
    print(f"an interrupt during a held-open experiment returned in {took:.3f}s")
    assert took < 1.0
