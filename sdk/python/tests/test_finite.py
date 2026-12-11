"""Keep known finite batches intact without consuming general iterators early."""

from __future__ import annotations

import os
import time
from collections.abc import Callable, Iterable, Iterator
from datetime import date
from pathlib import Path
from typing import Any

import pytest
from api_support import backend, yes
from conformance import Loopback

import thinkthen as tt


@pytest.mark.parametrize("backend", ["systemone", "openai"])
@pytest.mark.parametrize("container", [list, tuple])
@pytest.mark.parametrize("batch,requests", [(32, 1), (2, 4)])
def test_known_finite_inputs_keep_batches_bounded_and_invalid_neighbors_visible(
    backend: str,
    container: type[list[Any] | tuple[Any, ...]],
    batch: int,
    requests: int,
) -> None:
    records = container(
        [
            {"id": "one", "body": "refund"},
            object(),
            {"id": "three", "body": "ordinary"},
            {"id": True, "body": "refund"},
            None,
            {"id": "six", "body": "refund"},
            {"id": "seven", "body": "ordinary"},
        ]
    )
    path = Path(os.environ["THINKTHEN_CASES"]) / "typed/filter-rows.json"
    with Loopback(path) as server:
        client = tt.Client(
            backend=tt.Backend(backend),
            url=server.url,
            api_key="synthetic",
            batch=batch,
        )
        with client.decide_stream("Ready?", records, field="/body") as stream:
            rows = list(stream)
        assert [row.position for row in rows] == [1, 2, 3, 4, 5, 6, 7]
        assert [row.status for row in rows] == [
            "answered",
            "failed",
            "answered",
            "failed",
            "failed",
            "answered",
            "answered",
        ]
        assert [row.answer if row.answered else None for row in rows] == [
            True,
            None,
            False,
            None,
            None,
            True,
            False,
        ]
        assert [row.id for row in rows] == [
            "one",
            None,
            "three",
            None,
            None,
            "six",
            "seven",
        ]
        assert [row.error.code if row.error else None for row in rows] == [
            None,
            "record.invalid",
            None,
            "record.invalid",
            "record.missing",
            None,
            None,
        ]
        assert [row.probability for row in rows] == [
            0.9,
            None,
            0.1,
            None,
            None,
            0.9,
            0.1,
        ]
        assert server.count() == requests


class RecordList(list[str]):
    def __init__(self, consumed: list[str]) -> None:
        super().__init__(["body"])
        self.consumed = consumed

    def __iter__(self) -> Iterator[str]:
        self.consumed.append("converted")
        return super().__iter__()


class Records:
    def __init__(self, consumed: list[str]) -> None:
        self.consumed = consumed

    def __iter__(self) -> Iterator[str]:
        self.consumed.append("converted")
        yield "body"


@pytest.mark.parametrize("given", [RecordList, Records], ids=["list", "iterable"])
def test_finite_question_admission_precedes_record_conversion(
    given: Callable[[list[str]], Iterable[str]],
) -> None:
    consumed: list[str] = []
    client = tt.Client(backend="stub")
    records = given(consumed)
    invalid: Any = "not-a-numeric-threshold"
    with pytest.raises(tt.UsageError) as failure:
        client.decide_stream("Ready?", records, threshold=invalid)
    assert failure.value.code == "usage.threshold" and consumed == []


def test_a_refused_question_converts_no_held_record() -> None:
    import pandas as pd

    from thinkthen.pandas import ThinkThenAccessor

    conversions: list[str] = []

    class Day(date):
        def isoformat(self) -> str:
            conversions.append("converted")
            return super().isoformat()

    invalid: Any = "not-a-numeric-threshold"
    with tt.Client(backend="stub") as selected, pytest.raises(tt.UsageError) as failure:
        ThinkThenAccessor(pd.Series([Day(2026, 1, 2)], dtype=object)).decide(
            "Ready?", client=selected, threshold=invalid
        )
    assert failure.value.code == "usage.threshold" and conversions == []


def test_a_list_with_its_own_iterator_keeps_streaming() -> None:
    consumed: list[str] = []
    client = tt.Client(backend="stub")
    with client.decide_stream("Ready?", RecordList(consumed)) as stream:
        assert consumed == []
        rows = list(stream)
    assert consumed == ["converted"] and [row.item for row in rows] == ["body"]


def test_general_iterables_stay_lazy_until_the_first_pull() -> None:
    consumed: list[str] = []
    original = ValueError("caller source failed")

    class Records:
        def __iter__(self) -> Iterator[str]:
            consumed.append("iteration")
            yield "first"
            raise original

    client = tt.Client(backend="stub")
    stream = client.decide_stream("Ready?", Records())
    assert consumed == []
    with stream, pytest.raises(ValueError) as failure:
        list(stream)
    assert failure.value is original and consumed == ["iteration"]
    assert list(stream) == []


@pytest.mark.parametrize("container", [list, tuple])
def test_empty_finite_inputs_send_no_requests(
    container: type[list[Any] | tuple[Any, ...]],
) -> None:
    path = Path(os.environ["THINKTHEN_CASES"]) / "typed/decide-precision.json"
    with Loopback(path) as server:
        client = tt.Client(url=server.url, api_key="synthetic")
        with client.decide_stream("Ready?", container()) as stream:
            assert list(stream) == []
        assert server.count() == 0


@pytest.mark.parametrize("given", [list, iter], ids=["list", "iterator"])
def test_a_reader_that_pauses_on_rows_pays_for_no_extra_requests(
    tmp_path: Path, given: Callable[[list[str]], Iterable[str]]
) -> None:
    records = [f"message {index}" for index in range(200)]
    with backend(tmp_path, yes()) as server:
        client = tt.Client(url=server.url, api_key="synthetic", batch=20)
        read = 0
        with client.decide_stream("Ready?", given(records)) as stream:
            for row in stream:
                read += 1
                assert (row.position, row.item) == (read, records[read - 1])
                # Time spent on a row is the caller's, not an idle source's.
                if read % 20 == 1:
                    time.sleep(0.3)
        assert read == 200
        assert server.count() == 10


@pytest.mark.parametrize("given", [list, iter], ids=["list", "iterator"])
def test_stub_throughput(
    capsys: pytest.CaptureFixture[str],
    given: Callable[[list[str]], Iterable[str]],
) -> None:
    records = [f"record {index}" for index in range(20_000)]
    with tt.Client(backend="stub") as client:
        start = time.perf_counter()
        rows = client.decide_stream("Ready?", given(records)).to_list()
        elapsed = time.perf_counter() - start
    assert len(rows) == 20_000 and rows[-1].position == 20_000
    with capsys.disabled():
        name = "list" if given is list else "iterator"
        print(f"\nstub throughput ({name}): {20_000 / elapsed:.0f} rows per second")
