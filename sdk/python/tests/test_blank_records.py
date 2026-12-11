"""Blank scalar calls fail immediately."""

from __future__ import annotations

import asyncio
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from api_support import (
    backend,
    client,
    isolated_environment,  # noqa: F401 - shared pytest fixture.
)
from conformance import Loopback

import thinkthen as tt

pytestmark = pytest.mark.usefixtures("isolated_environment")

BLANK: list[Any] = ["", "   \n", {}]


@pytest.fixture
def server(tmp_path: Path) -> Iterator[Loopback]:
    with backend(tmp_path, [{"probability": 0.9}]) as running:
        yield running


@pytest.mark.parametrize("record", BLANK)
def test_a_blank_one_record_call_returns_record_empty(
    server: Loopback, record: Any
) -> None:
    with client(server) as selected, pytest.raises(tt.Failed) as raised:
        selected.decide("Ready?", record)
    assert raised.value.code == "record.empty"
    assert raised.value.rows[0].failed
    assert server.count() == 0


def test_a_blank_async_one_record_call_returns_record_empty(server: Loopback) -> None:
    async def scenario() -> None:
        async with tt.AsyncClient(
            backend="systemone",
            url=server.url,
            api_key="synthetic-loopback-key",
            batch=1,
            retry=tt.RetryPolicy(max_retries=0),
        ) as selected:
            with pytest.raises(tt.Failed) as raised:
                await selected.score("How big?", " ", levels=["small", "large"])
            assert raised.value.code == "record.empty"
            assert raised.value.rows[0].failed

    asyncio.run(scenario())
    assert server.count() == 0
