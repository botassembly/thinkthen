"""Run installed C consumers against both canonical provider wire fixtures."""
from shared_cases import run


def project(case, actual, expected, expected_rows):
    # The general call gives every row; a filter's row says whether it kept its record.
    actual["kept"] = [row.pop("kept", False) for row in actual["rows"] if row["function"] == "filter"]
    if "error" in actual:
        error = actual.pop("error")
        actual["error"] = error["code"]
        if "http_status" in error:
            actual["http_status"] = error["http_status"]
    kept = [row["status"] == "answered" and row["answer"] is True for row in expected_rows if row["function"] == "filter"]
    return kept, expected_rows, expected


run("c", project)
