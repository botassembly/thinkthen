"""Preserve Python exception transport, string enums and canonical declarations."""

from __future__ import annotations

import pickle
from typing import Any

import pytest

import thinkthen as tt


@pytest.mark.parametrize(
    "kind",
    [
        tt.ThinkThenError,
        tt.UsageError,
        tt.SetupError,
        tt.BackendError,
        tt.Cancelled,
        tt.InternalError,
        tt.Failed,
    ],
)
def test_exceptions_pickle_with_code_message_and_http_status(
    kind: type[tt.ThinkThenError],
) -> None:
    error = kind("backend.status", "backend refused the request", 503)
    restored = pickle.loads(pickle.dumps(error))
    assert type(restored) is kind
    assert restored.code == "backend.status"
    assert str(restored) == "backend refused the request"
    assert restored.http_status == 503


@pytest.mark.parametrize("kind", [tt.Function, tt.Status, tt.Backend, tt.BoundaryTag])
def test_enums_format_as_their_wire_values(kind: Any) -> None:
    for value in kind:
        assert str(value) == value.value
        assert f"{value}" == value.value
        assert format(value, ">30") == format(value.value, ">30")
