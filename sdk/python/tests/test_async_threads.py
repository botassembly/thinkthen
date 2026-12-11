"""Async streams wait on the event loop, start no thread and leave nothing running."""

from __future__ import annotations

import asyncio
import threading
from collections.abc import AsyncIterator, Iterator
from contextvars import ContextVar

import pytest
from api_support import isolated_environment  # noqa: F401 - shared pytest fixture.

import thinkthen as tt

pytestmark = pytest.mark.usefixtures("isolated_environment")


def test_a_hundred_open_async_streams_add_no_threads() -> None:
    async def scenario() -> None:
        entered = 0
        ready = asyncio.Event()
        released = asyncio.Event()

        async def records() -> AsyncIterator[str]:
            nonlocal entered
            entered += 1
            if entered == 100:
                ready.set()
            await released.wait()
            yield "body"

        async with tt.AsyncClient(backend="stub") as client:
            before = threading.active_count()
            reads = [
                asyncio.create_task(client.decide_stream("Ready?", records()).to_list())
                for _ in range(100)
            ]
            await asyncio.wait_for(ready.wait(), timeout=30)
            assert threading.active_count() == before
            released.set()
            results = await asyncio.wait_for(asyncio.gather(*reads), timeout=30)
            assert all(len(rows) == 1 and rows[0].error is None for rows in results)

    asyncio.run(scenario())


@pytest.mark.parametrize("cancel_task", [False, True])
def test_an_async_stream_stopped_early_or_cancelled_leaves_no_call_open(
    cancel_task: bool,
) -> None:
    async def scenario() -> None:
        entered = asyncio.Event()
        released = asyncio.Event()

        async def records() -> AsyncIterator[str]:
            entered.set()
            await released.wait()
            yield "body"

        client = tt.AsyncClient(backend="stub")
        stream = client.decide_stream(
            "Ready?", records() if cancel_task else ["first", "second"]
        )
        if cancel_task:
            pending = asyncio.create_task(anext(stream))
            await asyncio.wait_for(entered.wait(), timeout=30)
            pending.cancel()
            with pytest.raises(asyncio.CancelledError):
                await pending
        else:
            assert (await anext(stream)).position == 1
        await stream.aclose()
        assert await stream.to_list() == []
        # Closing waits for every call the client opened to end.
        await asyncio.wait_for(client.aclose(), timeout=30)
        assert client.usage.active_calls == 0

    asyncio.run(scenario())


def test_async_input_keeps_the_callers_context() -> None:
    current = ContextVar("stream-input", default="missing")

    def records() -> Iterator[str]:
        assert current.get() == "caller"
        yield "body"

    async def scenario() -> None:
        current.set("caller")
        async with tt.AsyncClient(backend="stub") as client:
            rows = await client.decide_stream("Ready?", records()).to_list()
            assert len(rows) == 1 and rows[0].error is None

    asyncio.run(scenario())
