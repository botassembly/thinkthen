#![cfg(test)]
//! The general call takes pushed records, words errors for the caller's
//! language, and `thinkthen call` describes itself.
#[cfg(feature = "command")]
use crate::support;

use thinkthen::{BackendName, Code, FunctionName, Language, OffsetUnit, Record, Settings, Step};

#[test]
fn a_call_asks_for_records_and_answers_each_one_sent() {
    let request =
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
    let mut call = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    let mut sent = Vec::new();
    let mut rows = Vec::new();
    loop {
        match call.next_step().unwrap() {
            Step::NeedsInput if sent.len() < 2 => {
                let id = sent.len() + 7;
                call.send(Record::json(
                    serde_json::json!({"id": id, "text": "Ready."}),
                ))
                .unwrap();
                sent.push(id);
            }
            Step::NeedsInput => call.end_input(),
            Step::Result(row) => rows.push(row["id"].as_u64().unwrap()),
            Step::Finished => break,
            _ => unreachable!(),
        }
    }
    assert_eq!(rows, [7, 8]);
}

/// A field selects a member of an object record. Text holds none, so a text
/// record ignores the field and is answered, as the same string sent as JSON
/// is; an object without the member fails with `record.missing`.
#[test]
fn a_text_record_ignores_a_selected_field_as_its_json_string_does() {
    let request = r#"{"operation": "ask", "question": {"function": "decide",
        "question": "Ready?", "field": "/selected"}}"#;
    let mut call = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    let mut records = [
        Record::text("plain text"),
        Record::from_json(r#""plain text""#),
        Record::json(serde_json::json!({"selected": "plain text"})),
        Record::json(serde_json::json!({"other": "plain text"})),
    ]
    .into_iter();
    let mut rows = Vec::new();
    loop {
        match call.next_step().unwrap() {
            Step::NeedsInput => match records.next() {
                Some(record) => call.send(record).unwrap(),
                None => call.end_input(),
            },
            Step::Result(row) => rows.push([
                row["status"].clone(),
                row["answer"].clone(),
                row["probability"].clone(),
                row["error"]["code"].clone(),
            ]),
            Step::Finished => break,
            _ => unreachable!(),
        }
    }
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], rows[1]);
    assert_eq!(rows[0], rows[2]);
    assert_eq!(rows[0][0], "answered");
    assert_eq!(rows[3][0], "failed");
    assert_eq!(rows[3][3], "record.missing");
}

fn stub() -> Result<thinkthen::Engine, thinkthen::Error> {
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
}

#[test]
fn a_kept_only_filter_keeps_its_failed_rows_for_the_one_error() {
    let request = r#"{"operation": "ask", "kept_only": true, "records": [null],
        "question": {"function": "filter", "question": "Ready?"}}"#;
    let mut call = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    call.end_input();
    let error = call.next_step().unwrap_err();
    assert_eq!(error.code(), Code::RecordMissing);
    assert!(
        error.message().starts_with("1 of 1 records failed"),
        "{error}"
    );
    let failed: Vec<_> = call.failed().map(|row| row.position()).collect();
    assert_eq!(failed, [1]);
    let report: serde_json::Value =
        serde_json::from_str(&thinkthen::error_json(&error, call.failed())).unwrap();
    assert_eq!(
        (&report["class"], &report["family"]),
        (&"record".into(), &"record".into())
    );
    assert_eq!(report["failed"][0]["error"]["code"], "record.missing");
    assert!(matches!(call.next_step(), Ok(Step::Finished)));
}

/// Run a filter over `records`, each sent one at a time, and give every step's row.
fn sent_filter(view: Option<&str>, records: &[Option<String>]) -> (Vec<serde_json::Value>, bool) {
    let mut request = serde_json::json!({"operation": "ask",
        "question": {"function": "filter", "question": "Ready?"}});
    if let Some(view) = view {
        request[view] = true.into();
    }
    let request = request.to_string();
    let mut call = thinkthen::call(&request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    let (mut sent, mut rows) = (records.iter(), Vec::new());
    loop {
        match call.next_step() {
            Ok(Step::NeedsInput) => match sent.next() {
                Some(Some(text)) => call.send(Record::text(text.clone())).unwrap(),
                Some(None) => call.send(Record::missing()).unwrap(),
                None => call.end_input(),
            },
            Ok(Step::Result(row)) => rows.push(row),
            Ok(Step::Finished) => return (rows, false),
            Err(error) => {
                assert_eq!(error.code(), Code::RecordMissing);
                return (rows, true);
            }
            _ => unreachable!(),
        }
    }
}

/// A kept-only filter over sent records names, on each kept row, the records
/// that failed since the kept row before it, so a layer holding a copy of each
/// sent record can free every other one below the row: it was declined.
#[test]
fn a_kept_row_names_the_failures_since_the_last_so_the_rest_below_were_declined() {
    let records: Vec<_> = (1..=60)
        .map(|n| (n % 7 != 3).then(|| format!("record {n}")))
        .collect();
    let (all, _) = sent_filter(None, &records);
    let with = |status: &str, answer: Option<bool>| -> Vec<u64> {
        let rows = all.iter().filter(|row| {
            row["status"] == status && answer.is_none_or(|answer| row["answer"] == answer)
        });
        rows.map(|row| row["position"].as_u64().unwrap()).collect()
    };
    let (kept, declined, failed) = (
        with("answered", Some(true)),
        with("answered", Some(false)),
        with("failed", None),
    );
    assert!(kept.len() > 5 && declined.len() > 5 && failed.len() == 9);
    let (rows, ended_failed) = sent_filter(Some("kept_only"), &records);
    assert!(ended_failed);
    let positions: Vec<_> = rows
        .iter()
        .map(|row| row["position"].as_u64().unwrap())
        .collect();
    assert_eq!(positions, kept);
    let mut below = 0;
    let mut named = Vec::new();
    for (row, position) in rows.iter().zip(&positions) {
        let since: Vec<_> = failed
            .iter()
            .copied()
            .filter(|failed| (below + 1..*position).contains(failed))
            .collect();
        match row.get("failed_before") {
            Some(listed) => assert_eq!(listed, &serde_json::json!(since), "{row}"),
            None => assert!(since.is_empty(), "{row}"),
        }
        named.extend(since);
        below = *position;
    }
    // Failures after the last kept row are named only by the end's error.
    let after = failed.iter().copied().filter(|failed| *failed > below);
    assert_eq!(
        named.iter().copied().chain(after).collect::<Vec<_>>(),
        failed
    );
    assert!(!named.is_empty());
    assert!(declined.iter().any(|declined| *declined < below));
}

/// Asked for its kept and failed rows, a filter gives both in input order and
/// drops only the declined ones, so a layer holding a copy of each sent record
/// frees every one below a result's position: it had its row, or was declined.
#[test]
fn a_filter_gives_its_kept_and_failed_rows_in_input_order_then_the_one_error() {
    let records: Vec<_> = (1..=60)
        .map(|n| (n % 7 != 3).then(|| format!("record {n}")))
        .collect();
    let (all, _) = sent_filter(None, &records);
    let failed = |row: &&serde_json::Value| row["status"] == "failed";
    let shown: Vec<_> = (all.iter())
        .filter(|row| row["kept"] == true || failed(row))
        .cloned()
        .collect();
    assert!(shown.iter().filter(failed).count() == 9 && shown.len() > 14);
    assert!(all.len() == 60 && all.len() > shown.len() + 5);
    let (rows, ended_failed) = sent_filter(Some("kept_and_failed"), &records);
    assert!(ended_failed);
    assert_eq!(rows, shown);
}

/// The settled count is how many records, from the start, are decided with no
/// result still to come. Each returned row settles the records up to it; a
/// kept-only filter holds its failed rows for the error, so its count stops
/// below the first of them.
#[test]
fn the_settled_count_follows_the_rows_returned_and_stops_below_a_held_failure() {
    let ask = |view: &str| {
        let request = format!(
            r#"{{"operation": "ask", {view} "records": ["a", "b", null, "c", "d"],
            "question": {{"function": "filter", "question": "Ready?"}}}}"#
        );
        let mut call = thinkthen::call(&request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
        call.end_input();
        let mut counts = vec![call.settled()];
        while let Ok(Step::Result(_)) = call.next_step() {
            counts.push(call.settled());
        }
        counts.push(call.settled());
        counts
    };
    assert_eq!(ask(""), [0, 1, 2, 3, 4, 5, 5]);
    let kept = ask(r#""kept_and_failed": true,"#);
    assert_eq!((kept[0], kept.last()), (0, Some(&5)));
    assert!(kept.contains(&3), "{kept:?}");
    let only = ask(r#""kept_only": true,"#);
    assert_eq!((only[0], only.last()), (0, Some(&2)));
}

/// The first record's failure is named on the first kept row, which still meets
/// the row schema `describe` gives for `ask`; no later row names it again.
#[test]
fn a_first_record_that_fails_is_named_by_the_first_kept_row() {
    let records: Vec<_> = std::iter::once(None)
        .chain((2..=20).map(|n| Some(format!("record {n}"))))
        .collect();
    let (rows, ended_failed) = sent_filter(Some("kept_only"), &records);
    assert!(ended_failed && rows.len() > 1);
    assert_eq!(
        rows[0]["failed_before"],
        serde_json::json!([1]),
        "{}",
        rows[0]
    );
    assert!(
        rows[1..]
            .iter()
            .all(|row| row.get("failed_before").is_none())
    );
    let mut describe = thinkthen::call(
        r#"{"operation": "describe"}"#,
        stub,
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(Step::Result(description)) = describe.next_step() else {
        panic!("describe gives one report");
    };
    let operations = description["operations"].as_array().unwrap();
    let ask = operations
        .iter()
        .find(|operation| operation["name"] == "ask");
    let schema = jsonschema::validator_for(&ask.unwrap()["output"]).unwrap();
    for row in &rows {
        assert!(schema.is_valid(row), "{row}");
    }
    let mut wrong = rows[0].clone();
    wrong["failed_before"] = serde_json::json!([0]);
    assert!(!schema.is_valid(&wrong), "{wrong}");
}

/// A cancel stops the call's reads even when a row is already waiting.
#[test]
fn a_read_after_cancel_is_cancelled_even_with_a_row_waiting() {
    let request = r#"{"operation": "ask", "records": ["a", "b", "c", "d"],
        "question": {"function": "decide", "question": "Ready?"}}"#;
    for _ in 0..100 {
        let mut call = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
        call.end_input();
        assert!(matches!(call.next_step(), Ok(Step::Result(_))));
        call.cancel();
        let failure = call.next_step().unwrap_err();
        assert_eq!(failure.code(), Code::LocalCancelled);
        // The fault stays the call's error, for a read that waits and one that polls.
        for _ in 0..2 {
            assert_eq!(call.next_step().unwrap_err(), failure);
            #[cfg(feature = "layer")]
            assert_eq!(
                call.next_step_within(std::time::Duration::ZERO)
                    .unwrap_err(),
                failure
            );
        }
    }
}

#[test]
fn describe_gives_schemas_that_admit_whole_requests() {
    let mut call = thinkthen::call(
        r#"{"operation": "describe"}"#,
        || panic!("describe needs no client"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(Step::Result(description)) = call.next_step() else {
        panic!("describe gives one report");
    };
    let input = |name: &str| {
        let operation = description["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|operation| operation["name"] == name)
            .unwrap();
        jsonschema::validator_for(&operation["input"]).unwrap()
    };
    let (ask, describe) = (input("ask"), input("describe"));
    let question = serde_json::json!({"function": "filter", "question": "Ready?"});
    for request in [
        serde_json::json!({"operation": "ask", "question": question, "records": ["x"]}),
        serde_json::json!({"operation": "ask", "question": question, "kept_only": true}),
        serde_json::json!({"operation": "ask", "question": question, "kept_and_failed": true}),
    ] {
        assert!(ask.is_valid(&request), "{request}");
        let text = request.to_string();
        thinkthen::call(&text, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    }
    for request in [
        serde_json::json!({"question": question}),
        serde_json::json!({"operation": "describe", "question": question}),
    ] {
        assert!(!ask.is_valid(&request), "{request}");
    }
    assert!(describe.is_valid(&serde_json::json!({"operation": "describe"})));
    assert!(!describe.is_valid(&serde_json::json!({})));
    assert!(!describe.is_valid(&serde_json::json!({"operation": "ask"})));
    let experiment = input("experiment");
    let step = serde_json::json!({"operation": "experiment", "action": "freeze",
        "spec": "refund.json", "offline": true});
    assert!(experiment.is_valid(&step));
    for wrong in [
        serde_json::json!({"operation": "experiment", "action": "fit", "spec": "refund.json"}),
        serde_json::json!({"operation": "experiment", "action": "run"}),
        serde_json::json!({"operation": "experiment", "action": "run", "spec": "refund.json",
            "shell": true}),
    ] {
        assert!(!experiment.is_valid(&wrong), "{wrong}");
        let error = thinkthen::call(&wrong.to_string(), stub, Language::Rust, OffsetUnit::Utf8)
            .unwrap_err();
        assert_eq!(error.code(), Code::UsageQuestion, "{wrong}");
    }
    let rule = serde_json::json!({"version": 1, "question": question, "policy": "cascade",
        "low": 0.2, "high": 0.8, "candidates": [{"backend": "cheap", "model": "cheap-1"},
            {"backend": "strong", "model": "strong-1"}]});
    let route = input("route");
    assert!(
        route.is_valid(&serde_json::json!({"operation": "route", "rule": rule,
        "records": ["x"]}))
    );
    assert!(!route.is_valid(&serde_json::json!({"operation": "route", "records": ["x"]})));
    let audit = input("audit");
    assert!(!audit.is_valid(&serde_json::json!({"operation": "audit", "rows": []})));
}

/// An operation that runs on the first read gives its error on that read and
/// the same error on every later one.
#[test]
fn a_report_operation_gives_its_error_on_every_read() {
    let directory = tempfile::tempdir().unwrap();
    let spec = directory.path().join("no-such-dir").join("refund.json");
    let request = serde_json::json!({"operation": "experiment", "action": "run",
        "spec": spec, "offline": true})
    .to_string();
    let mut call = thinkthen::call(
        &request,
        || panic!("an offline experiment needs no client"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let first = call.next_step().unwrap_err();
    assert_eq!(first.code(), Code::LocalIo);
    assert!(first.message().contains("refund.json"), "{first}");
    let again = call.next_step().unwrap_err();
    assert_eq!(
        (again.code(), again.message()),
        (first.code(), first.message())
    );
}

#[test]
fn another_thread_cancels_a_call_with_its_token() {
    let request =
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
    let directory = tempfile::tempdir().unwrap();
    let offline = serde_json::json!({"operation": "experiment", "action": "run",
        "spec": directory.path().join("refund.json"), "offline": true})
    .to_string();
    for request in [request, r#"{"operation": "describe"}"#, &offline] {
        let mut call = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
        let cancel = call.cancellation();
        std::thread::spawn(move || cancel.cancel()).join().unwrap();
        assert_eq!(
            call.next_step().unwrap_err().code(),
            Code::LocalCancelled,
            "{request}"
        );
    }
}

#[test]
fn requests_name_a_known_operation_and_only_its_members() {
    let decide = r#""question": {"function": "decide", "question": "Ready?"}"#;
    for (request, message) in [
        (
            format!("{{{decide}}}"),
            "operation: expected an operation name; received no operation member",
        ),
        (
            format!(r#"{{"operation": 1, {decide}}}"#),
            "operation: expected an operation name; received a value that is not a string",
        ),
        (
            format!(r#"{{"operation": "ask", "kept_only": 1, {decide}}}"#),
            "kept_only: expected true or false; received a value that is not a boolean",
        ),
        (
            format!(r#"{{"operation": "ask", "kept_only": true, {decide}}}"#),
            "kept_only: expected a filter question; received another function",
        ),
        (
            format!(r#"{{"operation": "ask", "kept_and_failed": 1, {decide}}}"#),
            "kept_and_failed: expected true or false; received a value that is not a boolean",
        ),
        (
            format!(r#"{{"operation": "ask", "kept_and_failed": true, {decide}}}"#),
            "kept_and_failed: expected a filter question; received another function",
        ),
        (
            format!(
                r#"{{"operation": "ask", "kept_only": true, "kept_and_failed": true, {decide}}}"#
            ),
            "kept_and_failed: expected a request without kept_only; received both",
        ),
    ] {
        let error = thinkthen::call(&request, stub, Language::Rust, OffsetUnit::Utf8).unwrap_err();
        assert_eq!(
            (error.code(), error.to_string().as_str()),
            (Code::UsageQuestion, message)
        );
    }
    let extra = r#"{"operation": "describe", "records": []}"#;
    let error = thinkthen::call(extra, stub, Language::Rust, OffsetUnit::Utf8).unwrap_err();
    assert_eq!(error.code(), Code::UsageQuestion);
}

#[test]
fn hints_name_the_callers_own_functions() {
    let band = r#"{"operation": "ask", "question": {"function": "filter", "question": "Ready?",
        "threshold": {"low": 0.2, "high": 0.8}}}"#;
    let refused = |language| {
        thinkthen::call(band, stub, language, OffsetUnit::Utf8)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        refused(Language::Python),
        "filter takes one numeric cut; for a low/high band, use decide_stream"
    );
    assert!(refused(Language::Go).ends_with("use client.DecideAll"));
    let collection =
        |language| thinkthen::layer_error(Code::UsageRecordKind, Some(FunctionName::Tag), language);
    assert_eq!(
        collection(Language::CSharp).to_string(),
        "tag takes one record; for many records, use TagStreamAsync"
    );
    assert_eq!(collection(Language::Ruby).class(), thinkthen::Class::Usage);
    let closed = thinkthen::layer_error(Code::UsageClosed, None, Language::Swift);
    assert_eq!(closed.code(), Code::UsageClosed);
    assert_eq!(
        closed.to_string(),
        "client: expected an open client; received a closed client"
    );
}

/// Every file under `path` in the repository whose name ends with `extension`.
fn source(path: &str, extension: &str) -> String {
    fn walk(path: &std::path::Path, extension: &str, text: &mut String) {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                walk(&entry.unwrap().path(), extension, text);
            }
        } else if path.to_string_lossy().ends_with(extension) {
            text.push_str(&std::fs::read_to_string(path).unwrap());
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut text = String::new();
    walk(&root.join(path), extension, &mut text);
    assert!(!text.is_empty(), "no {extension} files under {path}");
    text
}

#[test]
fn hints_name_functions_each_layer_defines() {
    // Filter and rank have no one-record form, so no layer asks for their hint.
    let functions = FunctionName::ALL
        .iter()
        .filter(|function| !matches!(function, FunctionName::Filter | FunctionName::Rank));
    for &function in functions {
        let name = format!("{function:?}").to_lowercase();
        let title = format!("{function:?}");
        // The name the hint must give, and how the layer's source defines it.
        for (language, path, extension, named, definition) in [
            (
                Language::Rust,
                "crates/thinkthen/src",
                ".rs",
                "rows".to_owned(),
                "pub fn {}<",
            ),
            (
                Language::Python,
                "sdk/python/thinkthen",
                ".py",
                format!("{name}_stream"),
                "def {}(",
            ),
            (
                Language::TypeScript,
                "sdk/typescript",
                ".d.ts",
                format!("{name}Stream"),
                "{}<",
            ),
            (
                Language::Java,
                "sdk/java/library/src/main",
                ".java",
                format!("{name}Stream"),
                " {}(",
            ),
            (
                Language::Kotlin,
                "sdk/kotlin/src/main",
                ".kt",
                format!("{name}Stream"),
                "ThinkThen.{}(",
            ),
            (
                Language::CSharp,
                "sdk/csharp/src",
                ".cs",
                format!("{title}StreamAsync"),
                " {}<",
            ),
            (
                Language::Go,
                "sdk/go/thinkthen",
                ".go",
                format!("{title}All"),
                "func (c *Client) {}[",
            ),
            (
                Language::Swift,
                "sdk/swift/Sources",
                ".swift",
                name.clone(),
                "func {}<",
            ),
            (
                Language::Ruby,
                "sdk/ruby/lib",
                ".rb",
                format!("{name}_each"),
                "def {}",
            ),
            (
                Language::Cpp,
                "sdk/cpp/include",
                ".hpp",
                "_each".to_owned(),
                "F##{}(",
            ),
            (
                Language::R,
                "sdk/r/R",
                ".R",
                format!("tt_{name}"),
                "\n{} <- function",
            ),
            (
                Language::Zig,
                "sdk/zig/src",
                ".zig",
                format!("{name}All"),
                "pub fn {}(",
            ),
            (
                Language::C,
                "crates/thinkthen-ffi/include",
                ".h",
                "thinkthen_call_open".to_owned(),
                " {}(",
            ),
            (
                Language::Sql,
                "extensions/sqlite/src",
                ".c",
                format!("thinkthen_{name}"),
                "\"{}\"",
            ),
        ] {
            let hint = thinkthen::layer_error(Code::UsageRecordKind, Some(function), language);
            let hint = hint.message().rsplit("use ").next().unwrap();
            assert!(
                hint.contains(&named),
                "{language:?} hint {hint} does not name {named}"
            );
            let definition = definition.replace("{}", &named);
            assert!(
                source(path, extension).contains(&definition),
                "{language:?} hint names {hint}, but {path} has no {definition:?}"
            );
        }
    }
}

#[test]
fn a_repeated_member_is_refused_as_the_request_refuses_it() {
    for request in [
        r#"{"operation": "describe", "operation": "describe"}"#,
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"},
            "question": {"function": "decide", "question": "Shipped?"}, "records": ["x"]}"#,
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?",
            "question": "Shipped?"}, "records": ["x"]}"#,
        r#"{"operation": "ask", "rule": {"version": 1, "version": 1}, "records": ["x"]}"#,
        r#"{"operation": "ask", "kept_only": true, "kept_only": true, "records": ["x"],
            "question": {"function": "filter", "question": "Ready?"}}"#,
    ] {
        let error = thinkthen::call(request, stub, Language::Rust, OffsetUnit::Utf8).unwrap_err();
        assert_eq!(error.code(), Code::UsageQuestion, "{request}");
    }
    // Members are passed on as written, so the plain request still opens.
    thinkthen::call(
        r#"{"records": ["x"], "operation": "ask",
            "question": {"function": "decide", "question": "Ready?"}}"#,
        stub,
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
}

/// A request over the size limit, 64 MiB unless the client sets another, is
/// refused before it is read; one at the limit is read.
#[test]
fn a_request_over_the_size_limit_is_refused_before_it_is_read() {
    let describe = r#"{"operation": "describe"}"#;
    let limit = std::num::NonZeroUsize::new(64).unwrap();
    let allowed = thinkthen::Allowed::default().max_request_bytes(limit);
    let full = format!("{describe:<64}");
    allowed
        .call(&full, stub, Language::Rust, OffsetUnit::Utf8)
        .unwrap();
    let refused = allowed
        .call(&format!("{full} "), stub, Language::Rust, OffsetUnit::Utf8)
        .unwrap_err();
    assert_eq!(
        (refused.code(), refused.message()),
        (
            Code::UsageQuestion,
            "request: expected at most 64 bytes; received 65 bytes"
        )
    );
    let large = format!(
        "{describe}{}",
        " ".repeat(64 * 1024 * 1024 + 1 - describe.len())
    );
    let refused = thinkthen::call(&large, stub, Language::Rust, OffsetUnit::Utf8).unwrap_err();
    assert_eq!(refused.code(), Code::UsageQuestion);
    assert!(
        refused.message().contains("at most 67108864 bytes"),
        "{refused}"
    );
    #[cfg(feature = "command")]
    {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("request.json");
        std::fs::write(&path, &large).unwrap();
        let output = support::command().arg("call").arg(&path).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(support::reported(&output), "usage.question");
    }
}

/// The command stops reading a request one byte past the core's limit, so an
/// endless input is refused as a large one is, without reading it all.
#[cfg(feature = "command")]
#[test]
fn the_command_stops_reading_a_request_past_the_limit() {
    use std::io::Write;
    let limit = 64 * 1024 * 1024;
    let mut child = support::command()
        .arg("call")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let chunk = vec![b' '; 1024 * 1024];
    let mut written = 0;
    // Four times the limit is more than a reader that stops could take.
    while written < 4 * limit && stdin.write_all(&chunk).is_ok() {
        written += chunk.len();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        written < 2 * limit,
        "wrote {written} bytes before the command stopped reading"
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(support::reported(&output), "usage.question");
}

#[cfg(feature = "command")]
#[test]
fn describe_lists_operations_codes_and_version_without_a_key() {
    use std::io::Write;
    let call = |request: &str| {
        let mut child = support::command()
            .arg("call")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let output = call(r#"{"operation": "describe"}"#);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    let description: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let names: Vec<_> = description["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|operation| operation["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ask",
            "route",
            "experiment",
            "audit",
            "usage",
            "toolbox",
            "question",
            "labels",
            "admit",
            "describe"
        ]
    );
    assert_eq!(
        description["operations"][0]["output"]["title"], "AnyRow",
        "{description}"
    );
    let version = thinkthen::ABI_VERSION;
    assert_eq!(description["interface"]["major"], version >> 16);
    assert_eq!(description["interface"]["minor"], version & 0xffff);
    let codes = description["codes"].as_array().unwrap();
    assert_eq!(codes.len(), thinkthen::Code::ALL.len());
    assert!(codes.contains(
        &serde_json::json!({"code": "backend.status", "family": "backend", "class": "backend"})
    ));
    assert!(codes.contains(
        &serde_json::json!({"code": "usage.key-missing", "family": "usage", "class": "setup"})
    ));

    let unknown = call(r#"{"operation": "fit"}"#);
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
    assert_eq!(support::reported(&unknown), "usage.question");
    assert!(unknown.stdout.is_empty());
}

#[test]
fn spans_count_in_the_unit_the_call_was_opened_with() {
    let text = "é one\né two\né three";
    let records: Vec<String> = (0..12).map(|i| format!("{text} {i}")).collect();
    let request = serde_json::json!({"operation": "ask", "records": records,
        "question": {"function": "find", "question": "Which line?"}})
    .to_string();
    let mut spans = 0;
    for (unit, measure) in [
        (OffsetUnit::Utf8, str::len as fn(&str) -> usize),
        (OffsetUnit::CodePoints, |text: &str| text.chars().count()),
    ] {
        let mut call = thinkthen::call(&request, stub, Language::Rust, unit).unwrap();
        call.end_input();
        while let Step::Result(row) = call.next_step().unwrap() {
            let Some(span) = row["answer"].as_object() else {
                continue;
            };
            let record = &records[row["position"].as_u64().unwrap() as usize - 1];
            let found = span["text"].as_str().unwrap();
            let start = record.find(found).unwrap();
            assert_eq!(span["start"], measure(&record[..start]), "{unit:?}: {row}");
            assert_eq!(
                span["end"],
                measure(&record[..start + found.len()]),
                "{unit:?}: {row}"
            );
            spans += 1;
        }
    }
    assert!(spans > 0, "the stub found no line");
}

#[test]
fn a_byte_unit_caller_still_saves_character_positions() {
    let records: Vec<String> = (0..12).map(|i| format!("é one\né two {i}")).collect();
    let find = serde_json::json!({"function": "find", "question": "Which line?"});
    for question in [
        find.clone(),
        serde_json::json!({"function": "annotate", "questions": {"line": find}}),
    ] {
        let request =
            serde_json::json!({"operation": "ask", "records": records, "question": question})
                .to_string();
        let mut saved_spans = 0;
        for unit in [OffsetUnit::Utf8, OffsetUnit::CodePoints] {
            let mut call = thinkthen::call(&request, stub, Language::Rust, unit).unwrap();
            call.end_input();
            while let Step::Result(row) = call.next_step().unwrap() {
                let record = &records[row["position"].as_u64().unwrap() as usize - 1];
                let (read, saved) = if row["function"] == "annotate" {
                    let entry = &row["answer"]["line"];
                    (&entry["answer"], &entry["saved"]["answer"])
                } else {
                    (&row["answer"], &row["saved"]["answer"])
                };
                let Some(found) = read["text"].as_str() else {
                    continue;
                };
                if unit == OffsetUnit::CodePoints {
                    assert!(
                        row.get("saved").is_none(),
                        "characters need no saved form: {row}"
                    );
                    continue;
                }
                let start = record.find(found).unwrap();
                assert_eq!(read["start"], start, "{row}");
                assert_eq!(saved["start"], record[..start].chars().count(), "{row}");
                assert_eq!(saved["text"], found, "{row}");
                let mut whole = row["saved"].clone();
                assert!(whole.get("saved").is_none(), "{row}");
                if row["function"] == "annotate" {
                    let entry = &row["answer"]["line"]["saved"];
                    assert_eq!(&whole["answer"]["line"].take(), entry, "{row}");
                }
                saved_spans += 1;
            }
        }
        assert!(saved_spans > 0, "the stub found no line for {question}");
    }
}

/// Open `request` with no client and give its one result, or its refusal.
fn admitted(
    allowed: &thinkthen::Allowed,
    request: &str,
) -> Result<serde_json::Value, thinkthen::Error> {
    let mut call = allowed.call(
        request,
        || panic!("admit opens no client"),
        Language::Python,
        OffsetUnit::Utf8,
    )?;
    let Ok(Step::Result(result)) = call.next_step() else {
        panic!("admit gives one result");
    };
    assert!(matches!(call.next_step(), Ok(Step::Finished)));
    Ok(result)
}

/// `admit` checks a request as opening it would, names its operation, and runs
/// nothing: it needs no client, and a refused request is refused in the same
/// code and words.
#[test]
fn admit_checks_a_request_without_running_it() {
    let allowed = thinkthen::Allowed::default();
    let ask = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
    let checked = admitted(
        &allowed,
        &format!(r#"{{"operation": "admit", "request": {ask}}}"#),
    );
    assert_eq!(checked.unwrap(), serde_json::json!({"operation": "ask"}));
    let band = r#"{"operation": "ask", "question": {"function": "filter", "question": "Ready?",
        "threshold": {"low": 0.2, "high": 0.8}}}"#;
    let direct = thinkthen::call(band, stub, Language::Python, OffsetUnit::Utf8).unwrap_err();
    let wrapped = admitted(
        &allowed,
        &format!(r#"{{"operation": "admit", "request": {band}}}"#),
    )
    .unwrap_err();
    assert_eq!(
        (wrapped.code(), wrapped.message()),
        (direct.code(), direct.message())
    );
    assert!(
        wrapped.message().ends_with("use decide_stream"),
        "{wrapped}"
    );
    let nested = format!(
        r#"{{"operation": "admit", "request": {{"operation": "admit", "request": {ask}}}}}"#
    );
    let refused = admitted(&allowed, &nested).unwrap_err();
    assert_eq!(refused.code(), Code::UsageQuestion);
    assert!(refused.message().contains("another admit"), "{refused}");
}

/// An `admit` of an experiment that may start a program reads, writes and
/// starts nothing; a client that starts no program refuses it as opening would.
#[test]
fn admit_of_an_experiment_touches_no_file() {
    let folder = std::env::temp_dir().join(format!("thinkthen-admit-{}", std::process::id()));
    let spec = folder.join("refund.json");
    let request = serde_json::json!({"operation": "admit", "request": {"operation": "experiment",
        "action": "run", "spec": spec, "allow_shell": true}})
    .to_string();
    let checked = admitted(&thinkthen::Allowed::default(), &request).unwrap();
    assert_eq!(checked, serde_json::json!({"operation": "experiment"}));
    assert!(!folder.exists(), "admit touched {}", folder.display());
    let shell = admitted(&thinkthen::Allowed::default().shell(false), &request).unwrap_err();
    assert_eq!(shell.code(), Code::UsageNotAllowed);
    let serving = admitted(&thinkthen::Allowed::serving(), &request).unwrap_err();
    assert_eq!(serving.code(), Code::UsageNotAllowed);
    assert!(serving.message().contains("experiment"), "{serving}");
    assert!(!folder.exists());
}

/// Every filter row a general call gives says whether the filter kept its
/// record, by the one rule the kept-only view uses; other functions' rows do not.
#[test]
fn filter_rows_say_whether_the_record_was_kept() {
    let records: Vec<_> = (1..=40)
        .map(|n| (n % 9 != 4).then(|| format!("record {n}")))
        .collect();
    let (rows, _) = sent_filter(None, &records);
    assert_eq!(rows.len(), records.len());
    for row in &rows {
        let kept = row["status"] == "answered" && row["answer"] == true;
        assert_eq!(row["kept"], kept, "{row}");
    }
    assert!(rows.iter().any(|row| row["kept"] == true));
    assert!(
        rows.iter()
            .any(|row| row["kept"] == false && row["status"] == "answered")
    );
    let (kept, _) = sent_filter(Some("kept_only"), &records);
    assert!(!kept.is_empty() && kept.iter().all(|row| row["kept"] == true));
    let decide = r#"{"operation": "ask", "records": ["Ready."],
        "question": {"function": "decide", "question": "Ready?"}}"#;
    let mut call = thinkthen::call(decide, stub, Language::Rust, OffsetUnit::Utf8).unwrap();
    call.end_input();
    let Ok(Step::Result(row)) = call.next_step() else {
        panic!("decide gives a row");
    };
    assert!(row.get("kept").is_none(), "{row}");
}

/// `describe` lists the backend names a client can be opened with.
#[test]
fn describe_lists_the_backend_names() {
    let mut describe = thinkthen::call(
        r#"{"operation": "describe"}"#,
        || panic!("describe needs no client"),
        Language::R,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(Step::Result(description)) = describe.next_step() else {
        panic!("describe gives one report");
    };
    let names: Vec<_> = BackendName::ALL.iter().map(|name| name.as_str()).collect();
    assert_eq!(description["backends"], serde_json::json!(names));
    assert_eq!(
        description["backends"],
        serde_json::json!(["systemone", "openai", "stub"])
    );
}

/// A layer that refuses a threshold no JSON can carry, such as an infinite
/// one, names the `nonfinite_threshold` site and gets the core's own code and words.
#[cfg(feature = "layer")]
#[test]
fn the_threshold_site_gives_the_cores_threshold_refusal() {
    let core = thinkthen::Cut::new(f64::NAN).unwrap_err();
    assert_eq!(core.code(), Code::UsageThreshold);
    let site = thinkthen::layer::layer_error_json(
        r#"{"code": "usage.threshold", "language": "zig", "site": "nonfinite_threshold"}"#,
    );
    assert_eq!((site.code(), site.message()), (core.code(), core.message()));
}
