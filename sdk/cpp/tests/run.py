"""Run public C++ consumers against canonical wire fixtures and expected projections.

C++ observes kept original records and failed error rows through its public API.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "c/tests"))
from shared_cases import run


def project(case, actual, expected, expected_rows):
    # Public filter returns original kept inputs; declined rows are not exposed.
    if case["request"]["question"]["function"] != "filter":
        return [], expected_rows, expected
    kept = [case["request"]["records"][row["position"] - 1] for row in expected_rows
            if row["status"] == "answered" and row["answer"] is True]
    expected_rows = [row for row in expected_rows if row["status"] == "failed"]
    return kept, expected_rows, expected_rows if isinstance(expected, list) else expected


run("cpp", project, lambda name: [None, "shortcut"] if name == "find-field-name.json" else [None])
