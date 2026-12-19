"""Drive the installed Swift consumer with the authoritative typed manifest."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

env = {key: os.environ[key] for key in ("PATH", "HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "TMPDIR", "LLVM_PROFILE_FILE", "SystemRoot", "THINKTHEN_SWIFT_AUDIT_LIBRARY") if key in os.environ}
if sys.argv[1] == '--readme-only':
    subprocess.run([sys.argv[2]], env=dict(env, THINKTHEN_BACKEND="stub"), check=True, capture_output=True, timeout=120)
    sys.exit(0)

consumer, root, loopback = sys.argv[1:]
root = Path(root)
not_applicable = 0
sys.path.insert(0, str(root / "scripts"))
sys.path.insert(0, str(root / "scripts/release"))
from filter_contract import expected_filter
from test_control import read_line, request as fixture_request
with tempfile.TemporaryDirectory() as folder:
    broken = Path(folder) / "broken-engine"
    broken.write_bytes(b"not a shared library\n")
    for unloadable in (Path(folder) / "missing-engine", broken):
        subprocess.run([consumer, "load-failure", str(unloadable)], env=dict(env, THINKTHEN_LIBRARY=str(unloadable)), check=True, timeout=120)
subprocess.run([sys.executable, str(root / "sdk/c/tests/toolbox.py"), consumer, str(root)], env=env, check=True)
# Swift's own form refusals give the library's code and words for each shared site case.
refusals = json.loads((root / "conformance/public-contract/layer-refusals.json").read_text())
result = subprocess.run([consumer, "layer-sites", str(root / "conformance/public-contract/layer-refusals.json")],
                        env=env, check=True, capture_output=True, text=True, timeout=60)
lines = dict(line.split("\t", 1) for line in result.stdout.splitlines())
for case in refusals["cases"]:
    if "site" not in case:
        continue
    if lines[case["name"]].startswith("not applicable: "):
        not_applicable += 1
        print("swift layer refusal " + case["name"] + ": " + lines[case["name"]])
        continue
    assert lines[case["name"]] == case["code"] + "\t" + case["message"], (case["name"], lines[case["name"]])
print("Installed Swift: form refusals give the library's code and words")
network_env = dict(env, THINKTHEN_API_KEY="loopback-test-key", OPENAI_API_KEY="loopback-test-key")


def command(server, text, *, timeout=30):
    return fixture_request(server, text, timeout=timeout)


@contextmanager
def fixture(*args):
    server = subprocess.Popen([loopback, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
    try:
        url = f"http://127.0.0.1:{int(read_line(server.stdout))}/v1"
        yield server, url
        assert command(server, "shutdown") == ""
        assert server.wait(timeout=30) == 0
    finally:
        if server.poll() is None:
            server.kill()
            server.wait(timeout=30)


def normalize(row, backend, model):
    row = dict(row)
    source = row.pop("source", None)
    if source is not None:
        assert source["backend"] == backend and source["model"] == model, source
        identity = source["question_identity"]
        assert len(identity) == 64 and all(c in "0123456789abcdef" for c in identity), source
        remaining = {key: value for key, value in source.items() if key not in ("backend", "model", "question_identity", "service_identity")}
        if remaining:
            row["source"] = remaining
    if row.get("error"):
        row["error"].pop("message", None)
    if row["function"] == "annotate" and row.get("answer"):
        row["answer"] = {name: normalize(child, backend, model) for name, child in row["answer"].items()}
    return row


subprocess.run([sys.executable, str(root / "scripts/release/swift.py"), consumer,
                str(root / "construction/stub.json")], env=env, check=True)
manifest_path = root / "conformance/typed/manifest.json"
manifest = json.loads(manifest_path.read_text())
single_entry = "decide-precision.json"
assert single_entry in manifest["cases"]
single_cases = {"decide": (single_entry, json.loads((manifest_path.parent / single_entry).read_text()))}
with tempfile.TemporaryDirectory() as folder:
    request_path = Path(folder) / "case.json"
    for entry in manifest["cases"]:
        path = manifest_path.parent / entry
        case = json.loads(path.read_text())
        if "swift" in case.get("not_applicable", {}):
            not_applicable += 1
            print("swift canonical " + entry + ": not applicable: " + case["not_applicable"]["swift"])
            continue
        for backend in manifest["backends"]:
            settings = {**manifest["client"], **case.get("client", {}), "backend": backend}
            request_path.write_text(json.dumps({"client": settings, "request": case["request"], "cancelled": case.get("cancelled", False)}))
            with fixture(str(path)) as (server, url):
                result = subprocess.run([consumer, str(request_path), url], env=network_env, check=True, capture_output=True, text=True, timeout=120)
                actual = json.loads(result.stdout)
                if case['request']['question']['function'] == 'filter' and isinstance(actual, dict) and 'kept' in actual:
                    actual['failed'] = [normalize(row, backend, settings['model']) for row in actual['failed']]
                    expected = expected_filter(case)
                else:
                    if isinstance(actual, dict):
                        assert not actual.get('rows'), (entry, actual)
                        actual = {key: actual[key] for key in ('error', 'http_status') if key in actual}
                    else:
                        actual = [normalize(row, backend, settings['model']) for row in actual]
                    expected = case['expected']
                assert actual == expected, (entry, backend, actual, expected)
                assert int(command(server, "count")) == case["requests"], (entry, backend)
    for function, (entry, case) in single_cases.items():
        for backend in manifest["backends"]:
            settings = {**manifest["client"], **case.get("client", {}), "backend": backend}
            request_path.write_text(json.dumps({"client": settings, "request": case["request"]}))
            with fixture(str(manifest_path.parent / entry)) as (server, url):
                result = subprocess.run([consumer, "single", str(request_path), url], env=network_env,
                                        check=True, capture_output=True, text=True, timeout=120)
                actual = [normalize(row, backend, settings["model"]) for row in json.loads(result.stdout)]
                assert actual == case["expected"], ("single", function, backend, actual, case["expected"])
                assert int(command(server, "count")) == case["requests"], ("single", function, backend)
print("Installed Swift: single-record entry preserves the shared precision case on both wires")

for index, case in enumerate(json.loads((root / "construction/options.json").read_text())):
    if "swift" in case.get("not_applicable", {}):
        not_applicable += 1
        print("swift options " + case["name"] + ": not applicable: " + case["not_applicable"]["swift"])
        continue
    if "expected_error" in case and case["expected_error"] != "usage.settings":
        saved = {"entries": {"option": {"question": case["request"]["question"]}}}
        result = subprocess.run([consumer, "toolbox-invalid", json.dumps(saved)],
                                env=env, check=True, capture_output=True, text=True, timeout=30)
        assert result.stdout.splitlines()[0] == case["expected_error"], (case["name"], result.stdout)
    else:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "options.json"
            path.write_text(json.dumps(case))
            result = subprocess.run([consumer, str(path)], env=env, check=True,
                                    capture_output=True, text=True, timeout=30)
            actual = json.loads(result.stdout)
        expected = {"error": case["expected_error"]} if "expected_error" in case else expected_filter(case) if case["request"]["question"]["function"] == "filter" else case["expected"]
        assert actual == expected, (case["name"], actual, expected)
print("Installed Swift: every shared construction option case passed")

# Finite array admission retains batching around an invalid structured record.
case_path = manifest_path.parent / "tag-batching.json"
case = json.loads(case_path.read_text())
case["request"]["records"].insert(1, {"id": {"invalid": True}})
with tempfile.TemporaryDirectory() as folder:
    request_path = Path(folder) / "finite.json"
    for backend in manifest["backends"]:
        settings = {**manifest["client"], **case["client"], "backend": backend}
        request_path.write_text(json.dumps({"client": settings, "request": case["request"], "cancelled": case.get("cancelled", False)}))
        with fixture(str(case_path)) as (server, url):
            result = subprocess.run([consumer, str(request_path), url], env=network_env,
                                    check=True, capture_output=True, text=True, timeout=120)
            rows = [normalize(row, backend, settings["model"]) for row in json.loads(result.stdout)]
            assert len(rows) == 4 and rows[1]["position"] == 2, rows
            assert rows[1]["status"] == "failed" and rows[1]["error"]["code"] == "record.invalid", rows
            good = rows[:1] + rows[2:]
            for index, row in enumerate(good, 1):
                row["position"] = index
            assert good == case["expected"], good
            assert int(command(server, "count")) == case["requests"]

for stage in ("headers", "body", "refusal-body"):
    with fixture("--held", stage) as (server, url):
        child = subprocess.Popen([consumer, "cancel", url], stdin=subprocess.PIPE, env=network_env)
        try:
            assert command(server, "arrived") == "arrived"
            child.stdin.write(b"c")
            child.stdin.flush()
            assert command(server, "closed", timeout=2) == "closed"
            assert child.wait(timeout=2) == 0
            assert command(server, "count") == "1"
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=2)
result = subprocess.run([consumer, "surface"], env=env, capture_output=True, text=True, timeout=120)
assert result.returncode == 0, (result.stdout, result.stderr)
assert result.stdout == "Swift public interface passed\n", result.stdout

from abi import check_abi
check_abi(consumer, env)
print("Installed Swift consumer: typed manifest through both wires, exact IDs, cancellation, owned rows and ABI checks pass")
print(f"Swift: {not_applicable} shared cases not applicable")
