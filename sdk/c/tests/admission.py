"""Check shared admission cases through each native SDK's public boundaries."""
import json
from pathlib import Path
import subprocess
import sys


def check(consumer, root, surface, env):
    cases = json.loads((Path(root) / "conformance/public-contract/usage-admission.json").read_text())
    assert surface in ("c", "cpp", "swift", "zig"), surface
    for case in cases:
        assert case["kind"] == "admission", case["name"]
        boundary = case["boundary"]
        value = case["input"]
        message = case["message"]
        if surface == "c" and boundary != "question":
            mode = "admission-" + boundary
            coverage = "direct"
        elif surface == "swift" and boundary == "question":
            mode = "admission-question"
            coverage = "direct saved question decode and public call admission"
            # Swift gives the question to the library inside its request, as C's request does.
            message = "request." + message
        elif boundary == "settings":
            reason = ("JSONDecoder rejects the string before library admission"
                      if surface == "swift" else
                      "typed settings cannot represent a string max_retries")
            declared = case.get("not_applicable", {}).get(surface)
            assert declared, (case["name"], surface, "unmarked admission omission")
            print(f"{surface} admission: {case['name']}: not applicable: {declared}")
            continue
        elif boundary == "toolbox":
            mode = "toolbox-invalid"
            coverage = "direct Toolbox saved JSON"
        else:
            mode = "toolbox-invalid"
            value = {"entries": {"admission": {"question": value}}}
            assert message.startswith("question."), message
            message = "toolbox.entries.[0]." + message
            coverage = "public saved-entry projection of serialized question"
            reason = "typed questions cannot represent malformed serialized fields"
            print(f"{surface} admission: {case['name']}: direct question unsupported: {reason}")
        assert_error(consumer, mode, value, case, message, env)
        print(f"{surface} admission: {case['name']}: {coverage}")
        if surface == "c" and boundary == "question":
            # The general call's request adds the library's request path prefix.
            assert_error(consumer, "admission-request", {"operation": "ask", "question": case["input"], "records": []},
                         case, "request." + case["message"], env)
            print(f"{surface} admission: {case['name']}: general request projection")


def check_selection(consumer, root, surface, env):
    """Select from a toolbox as each layer's typed selector does: the library refuses."""
    fixture = json.loads((Path(root) / "conformance/public-contract/layer-refusals.json").read_text())
    definitions = fixture["toolbox"]
    # C and C++ read the saved form; Swift and Zig read the definitions.
    toolbox = ({"entries": {name: {"question": question} for name, question in definitions.items()}}
               if surface in ("c", "cpp") else definitions)
    for case in fixture["cases"]:
        if case["boundary"] != "toolbox":
            continue
        select = case["select"]
        command = [consumer, "toolbox-select", json.dumps(toolbox), select["name"], select["function"],
                   *select.get("labels", [])]
        result = subprocess.run(command, env=env, check=True, capture_output=True, text=True)
        actual = result.stdout.rstrip("\n").split("\n", 1)
        assert actual == [case["code"], case["message"]], (case["name"], surface, actual)
        print(f"{surface} layer refusal: {case['name']}: typed toolbox selection")


def check_saved(consumer, root, surface, env):
    """Read each saved layer refusal case through the layer's own saved read: refused in its words."""
    fixture = json.loads((Path(root) / "conformance/public-contract/layer-refusals.json").read_text())
    for case in fixture["cases"]:
        if case["boundary"] != "saved":
            continue
        saved = {"entries": {name: {"question": question} for name, question in case["toolbox"].items()}}
        assert_error(consumer, "toolbox-invalid", saved, case, case["messages"][surface], env)
        print(f"{surface} layer refusal: {case['name']}: saved toolbox read")


def assert_error(consumer, mode, value, case, message, env):
    result = subprocess.run([consumer, mode, json.dumps(value)], env=env, capture_output=True, text=True)
    assert result.returncode == 0, (case["name"], mode, result.returncode, result.stderr)
    assert "secret-placeholder" not in result.stdout + result.stderr, case["name"]
    actual = result.stdout.rstrip("\n").split("\n", 1)
    if mode == "admission-request":
        refusal = json.loads(result.stdout)
        actual = [refusal["code"], refusal["message"]]
    assert actual == [case["code"], message], (case["name"], mode, actual, message)


if __name__ == "__main__":
    consumer, root, surface = sys.argv[1:]
    sys.path.insert(0, str(Path(root) / "databases"))
    from testing import child_environment

    environment = child_environment()
    check(consumer, root, surface, environment)
    check_saved(consumer, root, surface, environment)
    check_selection(consumer, root, surface, environment)
