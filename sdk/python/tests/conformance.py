"""Run shared cases using only an installed public package and the test backend."""

from __future__ import annotations

import argparse
import gc
import json
import math
import os
import subprocess
import sys
import weakref
from collections.abc import Iterable, Mapping
from dataclasses import fields, is_dataclass
from enum import Enum
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast

import thinkthen as tt

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts"))
from test_control import read_line  # type: ignore[import-not-found]

if TYPE_CHECKING:
    from typing_extensions import Self


def child_environment() -> dict[str, str]:
    folders = ("XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME")
    names = ("PATH", "HOME", *folders, "SYSTEMROOT", "TMPDIR", "TEMP", "TMP")
    return {name: os.environ[name] for name in names if name in os.environ}


class Loopback:
    def __init__(self, case_path: Path) -> None:
        self.process = subprocess.Popen(
            [os.environ["THINKTHEN_LOOPBACK"], str(case_path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=child_environment(),
        )
        assert self.process.stdout is not None
        try:
            port = int(read_line(self.process.stdout).strip())
        except BaseException:
            self.process.kill()
            self.process.communicate(timeout=30)
            raise
        self.url = f"http://127.0.0.1:{port}/v1"

    def count(self) -> int:
        assert self.process.stdin is not None
        assert self.process.stdout is not None
        self.process.stdin.write("count\n")
        self.process.stdin.flush()
        return int(read_line(self.process.stdout))

    def close(self) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write("shutdown\n")
        self.process.stdin.flush()
        try:
            _, stderr = self.process.communicate(timeout=30)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.communicate(timeout=30)
            raise
        assert self.process.returncode == 0, stderr

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exception: object) -> None:
        self.close()


def plain(value: Any) -> Any:
    if isinstance(value, Enum):
        return value.value
    if is_dataclass(value) and hasattr(value, "status"):
        return outcome_json(value)
    if is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: plain(getattr(value, field.name))
            for field in fields(value)
            if (field.name != "name" or getattr(value, field.name) is not None)
            and (field.name != "either" or getattr(value, field.name))
        }
    if isinstance(value, Mapping):
        return {key: plain(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    return value


def outcome_json(row: Any) -> dict[str, Any]:
    result: dict[str, Any] = {
        "function": plain(row.function),
        "status": plain(row.status),
    }
    if row.status == "answered":
        result["answer"] = plain(row.answer)
    if row.error is not None:
        result["error"] = {"code": plain(row.error.code), "message": row.error.message}
        if row.error.http_status is not None:
            result["error"]["http_status"] = row.error.http_status
    if row.probability is not None:
        result["probability"] = row.probability
    if row.detail is not None:
        result["detail"] = plain(row.detail)
    return result


def row_json(row: Any) -> dict[str, Any]:
    result = outcome_json(row)
    result.update(position=row.position, source=plain(row.source))
    if row.id is not None:
        result["id"] = row.id
    return result


def admitted(value: dict[str, Any]) -> Any:
    fields = dict(value)
    function = fields.pop("function")
    if function == "relate":
        fields["rules"] = [tt.RelationRule(**rule) for rule in fields["rules"]]
    if isinstance(fields.get("threshold"), dict):
        band = fields["threshold"]
        fields["threshold"] = tt.Band(band["low"], band["high"])
    question = fields.pop("question", None)
    return (
        getattr(tt, function.capitalize() + "Question")(**fields)
        if question is None
        else getattr(tt, function.capitalize() + "Question")(question, **fields)
    )


def request_stream(
    client: tt.Client, request: dict[str, Any], cancel: tt.Cancel | None = None
) -> tt.RowStream[Any] | tt.KeptStream[Any]:
    definition = request["question"]
    function = definition["function"]
    records = request.get("records", [])
    options = {"name": request.get("name"), "cancel": cancel}
    if function == "annotate":
        return client.annotate_stream(
            tt.AnnotationQuestions(
                {
                    name: admitted(value)
                    for name, value in definition["questions"].items()
                }
            ),
            records,
            field=definition.get("field"),
            name=request.get("name"),
            cancel=cancel,
        )
    question = admitted(definition)
    if function in {"filter", "rank"}:
        method = function
        return cast(
            tt.RowStream[Any] | tt.KeptStream[Any],
            getattr(client, method)(question, records, **options),
        )
    if function in {"recognize", "relate"}:
        return cast(
            tt.RowStream[Any],
            getattr(client, function + "_stream")(question, records, **options),
        )
    return cast(
        tt.RowStream[Any],
        getattr(client, function + "_stream")(question, records, **options),
    )


def check_filter(
    client: tt.Client,
    request: dict[str, Any],
    expected: list[Any],
    cancel: tt.Cancel | None = None,
) -> None:
    """Filter exposes kept originals and failed rows, not every wire row."""
    records = request.get("records", [])
    kept: list[Any] = []
    failed: list[Any] = []
    try:
        with client.filter(
            admitted(request["question"]),
            records,
            name=request.get("name"),
            cancel=cancel,
        ) as stream:
            kept.extend(stream)
    except tt.Failed as error:
        failed = list(error.rows)
    wanted = [
        records[row["position"] - 1]
        for row in expected
        if row["status"] == "answered" and row["answer"]
    ]
    assert kept == wanted
    assert all(any(item is original for original in records) for item in kept)
    assert_expected(
        [normalized_row(row_json(row)) for row in failed],
        [row for row in expected if row["status"] == "failed"],
    )


def normalized_row(value: Any) -> Any:
    """Remove engine-owned provenance and unstable error messages, nothing else."""
    if isinstance(value, list):
        return [normalized_row(item) for item in value]
    if not isinstance(value, dict):
        return value
    result = {}
    for key, item in value.items():
        if key == "message" and isinstance(value.get("code"), str):
            continue
        if key == "source" and isinstance(item, dict) and "question_identity" in item:
            item = {
                name: entry
                for name, entry in item.items()
                if name
                not in {"backend", "model", "question_identity", "service_identity"}
            }
            if not item:
                continue
        result[key] = normalized_row(item)
    return result


def assert_expected(actual: Any, expected: Any) -> None:
    """Shared cases omit messages and source, but every declared value is exact."""
    if isinstance(expected, dict):
        assert isinstance(actual, dict)
        assert set(actual) == set(expected), (actual, expected)
        for name, value in expected.items():
            assert name in actual
            assert_expected(actual[name], value)
    elif isinstance(expected, list):
        assert isinstance(actual, list) and len(actual) == len(expected)
        for item, wanted in zip(actual, expected, strict=False):
            assert_expected(item, wanted)
    else:
        assert type(actual) is type(expected) and actual == expected, (actual, expected)


def admission_cases(directory: Path) -> None:
    cases = json.loads(
        (directory / "public-contract" / "usage-admission.json").read_text()
    )
    for case in cases:
        if case["kind"] != "admission":
            continue
        value = case["input"]
        message = case["message"]
        projection = case["boundary"] == "question" and "tags" in value
        if projection:
            # TagQuestion rejects unknown keywords before entering the library.
            value = {"entries": {"fixture": {"question": value}}}
            message = "toolbox.entries.[0]." + message
        route = "public projection (saved entry)" if projection else "direct"
        try:
            if case["boundary"] == "settings":
                settings = dict(value)
                settings["retry"] = tt.RetryPolicy(**settings["retry"])
                tt.Client(**settings).close()
            elif case["boundary"] == "toolbox" or projection:
                tt.Toolbox.from_json(json.dumps(value))
            else:
                admitted(value)
        except tt.ThinkThenError as error:
            assert error.code == case["code"], case["name"]
            assert str(error) == message, (case["name"], str(error), message)
            assert "secret-placeholder" not in str(error)
        else:
            raise AssertionError(f"admitted malformed fixture: {case['name']}")
        print(f"Admission {route}: {case['name']}")


def layer_refusal_cases(directory: Path) -> None:
    fixture = json.loads(
        (directory / "public-contract" / "layer-refusals.json").read_text()
    )
    entries = {
        name: {"question": question} for name, question in fixture["toolbox"].items()
    }
    toolbox = tt.Toolbox.from_json(json.dumps({"entries": entries}))
    for case in fixture["cases"]:
        if case.get("site") == "nonfinite_threshold":
            # JSON cannot carry an infinite threshold, so Python names the site.
            for value in (math.inf, math.nan, (0.2, math.inf)):
                try:
                    tt.Client(backend="stub").decide("Ready?", "body", threshold=value)
                except tt.ThinkThenError as error:
                    assert (error.code, str(error)) == (case["code"], case["message"])
                else:
                    raise AssertionError(f"admitted threshold {value}")
            print(f"Layer refusal: {case['name']}")
            continue
        if case["boundary"] == "layer" or "labels" in case["select"]:
            # Python selects no enum-typed question and reads forms and
            # answers through the core, so it raises no layer site itself.
            print(
                f"Not applicable: {case['name']}: Python makes no such refusal itself"
            )
            continue
        select = case["select"]
        message = case["messages"]["python"] if "messages" in case else case["message"]
        try:
            selector = toolbox
            if case["boundary"] == "saved":
                # Python's own saved read, which the library refuses in Python's words.
                saved = {name: {"question": q} for name, q in case["toolbox"].items()}
                selector = tt.Toolbox.from_json(json.dumps({"entries": saved}))
            getattr(selector, select["function"])(select["name"])
        except tt.ThinkThenError as error:
            assert error.code == case["code"], case["name"]
            assert str(error) == message, (case["name"], str(error))
        else:
            raise AssertionError(f"selected: {case['name']}")
        print(f"Layer refusal: {case['name']}")


def settings_options(directory: Path) -> None:
    cases = json.loads((directory / "construction/options.json").read_text())
    for case in cases:
        settings = dict(case["client"])
        policy = settings.pop("retry", {})
        settings["retry"] = tt.RetryPolicy(
            max_retries=policy.get("max_retries"),
            initial_backoff=policy.get("initial_backoff_ms", 0) / 1000,
            attempt_timeout=policy.get("attempt_timeout_ms", 120000) / 1000,
        )
        with tt.Client(**settings) as client:
            try:
                if "expected_error" in case:
                    tt.Toolbox.from_json(
                        json.dumps(
                            {
                                "entries": {
                                    "fixture": {"question": case["request"]["question"]}
                                }
                            }
                        )
                    )
                if (
                    case["request"]["question"]["function"] == "filter"
                    and "expected_error" not in case
                ):
                    check_filter(client, case["request"], case["expected"])
                    continue
                with request_stream(client, case["request"]) as stream:
                    actual = [row_json(row) for row in stream]
            except tt.ThinkThenError as error:
                assert error.code == case["expected_error"], case["name"]
            else:
                assert "expected_error" not in case, case["name"]
                expected_rows = [
                    {
                        **row,
                        "source": {
                            k: v
                            for k, v in row["source"].items()
                            if k != "service_identity"
                        },
                    }
                    if isinstance(row.get("source"), dict)
                    else row
                    for row in case["expected"]
                ]
                assert_expected(actual, expected_rows)
        print(f"Settings options: {case['name']}")


# The public exception each class of error raises.
CLASSES = {
    "usage": tt.UsageError,
    "backend": tt.BackendError,
    "record": tt.Failed,
    "cancelled": tt.Cancelled,
}


class Held(dict[str, str]):
    """A record whose liveness weak references can observe."""


def source_case(client: tt.Client, case: dict[str, Any]) -> int:
    """Filter records made one at a time; return the most still alive as each
    record is made and at each kept one."""
    source, expected = case["source"], case["expected"]
    alive: set[int] = set()

    def text(n: int) -> str:
        if (
            "empty_every" in source
            and n % source["empty_every"] == source["empty_from"]
        ):
            return ""
        return str(source["odd" if n % 2 else "even"]).replace("{n}", str(n))

    kept = peak = 0

    def records() -> Iterable[Held]:
        nonlocal peak
        for n in range(1, source["count"] + 1):
            gc.collect()
            peak = max(peak, len(alive))
            record = Held(text=text(n))
            alive.add(n)
            weakref.finalize(record, alive.discard, n)
            yield record

    failed: list[int] = []
    try:
        with client.filter(
            case["request"]["question"]["question"], records(), field="/text"
        ) as stream:
            for record in stream:
                kept += 1
                assert record["text"].startswith("keep"), record
                del record
                gc.collect()
                peak = max(peak, len(alive))
    except tt.Failed as error:
        assert error.code == expected.get("error"), error.code
        failed = [row.position for row in error.rows]
        assert all(row.item["text"] == expected["failed_item"] for row in error.rows), [
            row.item for row in error.rows
        ]
    assert failed == expected["failed"], failed
    gc.collect()
    assert kept == expected["kept"], kept
    assert peak <= expected["max_held"], peak
    assert len(alive) == expected["held_after"], len(alive)
    return peak


def run_all(directory: Path, scratch: Path) -> None:
    root = directory.parent.parent if directory.name == "typed" else directory.parent
    admission_cases(root / "conformance")
    layer_refusal_cases(root / "conformance")
    settings_options(root)
    if not (directory / "manifest.json").exists():
        directory = directory / "typed"
    manifest = json.loads((directory / "manifest.json").read_text())
    from entry_forms import shared_entry_forms

    shared_entry_forms(directory)
    count = 0
    for backend in manifest["backends"]:
        for filename in manifest["cases"]:
            path = directory / filename
            case = json.loads(path.read_text())
            # Defaults and credential policy remain engine-owned. Keys are synthetic.
            settings = (
                manifest["client"]
                | case.get("client", {})
                | {"backend": backend, "api_key": "synthetic-loopback-key"}
            )
            with Loopback(path) as server:
                actual: Any = []
                client = None
                try:
                    client = tt.Client(
                        backend=settings["backend"],
                        api_key=settings["api_key"],
                        url=server.url,
                        model=settings["model"],
                        batch=settings["batch"],
                        retry=tt.RetryPolicy(
                            max_retries=settings["retry"]["max_retries"]
                        ),
                    )
                    cancel = tt.Cancel()
                    if case.get("cancelled"):
                        cancel.cancel()
                    if case["request"]["question"][
                        "function"
                    ] == "filter" and isinstance(case["expected"], list):
                        check_filter(client, case["request"], case["expected"], cancel)
                        assert server.count() == case["requests"], (backend, filename)
                        count += 1
                        continue
                    with request_stream(client, case["request"], cancel) as stream:
                        for row in stream:
                            wire_row = row_json(row)
                            assert wire_row["source"]["backend"] == backend
                            assert wire_row["source"]["model"] == settings["model"]
                            actual.append(normalized_row(wire_row))
                            if case["request"]["question"]["function"] == "filter":
                                expected = case["expected"][len(actual) - 1]
                                assert row.kept is expected.get("answer", False)
                except tt.ThinkThenError as error:
                    assert not actual, (filename, actual)
                    if "expected_class" in case:
                        assert type(error) is CLASSES[case["expected_class"]], filename
                    actual = {"error": error.code}
                    if error.http_status is not None:
                        actual["http_status"] = error.http_status
                finally:
                    if client is not None:
                        client.close()
                assert_expected(actual, case["expected"])
                assert server.count() == case["requests"], (backend, filename)
                count += 1
    for backend in manifest["backends"]:
        for filename in manifest.get("source_cases", []):
            path = directory / filename
            case = json.loads(path.read_text())
            settings = manifest["client"] | case.get("client", {})
            with (
                Loopback(path) as server,
                tt.Client(
                    backend=backend,
                    api_key="synthetic-loopback-key",
                    url=server.url,
                    model=settings["model"],
                    batch=settings["batch"],
                    retry=tt.RetryPolicy(max_retries=settings["retry"]["max_retries"]),
                ) as client,
            ):
                peak = source_case(client, case)
            print(f"Source case {case['name']} on {backend}: at most {peak} held")
            count += 1
    print(f"Installed wheel: {count} canonical backend cases passed")


def main(arguments: Iterable[str]) -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cases", required=True, type=Path)
    parser.add_argument("--scratch", required=True, type=Path)
    options = parser.parse_args(list(arguments))
    assert Path(tt.__file__).is_relative_to(Path(sys.prefix)), tt.__file__
    os.environ["THINKTHEN_API_KEY"] = "synthetic-loopback-key"
    run_all(options.cases, options.scratch)


if __name__ == "__main__":
    main(sys.argv[1:])
