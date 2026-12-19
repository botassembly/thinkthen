#![cfg(test)]
//! Saved entries and declared commands through the command boundary.
#![cfg(feature = "command")]
#![cfg(unix)]
use crate::loopback;

use crate::support;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use loopback::{KEY, Loopback};
use serde_json::{Value, json};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "thinkthen-run-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        path
    }
    fn run(&self, args: &[&str], input: &str) -> Output {
        let server = Loopback::answering(|q| {
            if q["criteria"].is_array() {
                return json!({"type":"score","probabilities":{"0":0.4,"1":0.6}});
            }
            let evidence = q["instructions"].as_str().unwrap().contains("evidence 5");
            json!({"type":"noul","noul":if evidence {0.77} else {0.47}})
        })
        .unwrap();
        self.run_on(&server, args, input)
    }
    fn run_on(&self, server: &Loopback, args: &[&str], input: &str) -> Output {
        let mut child = support::command()
            .current_dir(&self.0)
            .args(["run", "--allow-shell"])
            .args(args)
            .args(["--json", "--backend", "systemone", "--url", server.base()])
            .env("THINKTHEN_API_KEY", KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(error) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        child.wait_with_output().unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn question() -> Value {
    json!({"question":{"function":"decide","question":"Ready?"}})
}
fn rows(output: &Output) -> Vec<Value> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Rows with their raw field text, for values `Value` cannot hold.
fn raw_rows(output: &Output) -> Vec<BTreeMap<String, String>> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str::<BTreeMap<String, Box<serde_json::value::RawValue>>>(line)
                .unwrap()
                .into_iter()
                .map(|(field, value)| (field, value.get().to_owned()))
                .collect()
        })
        .collect()
}

#[test]
fn saved_questions_use_explicit_files_folders_and_local_lookup() {
    let fixture = Fixture::new();
    fixture.write("single.json", &question());
    fixture.write("thinkthen.json", &json!({"entries":{"ready":question()}}));
    for args in [
        vec!["single.json"],
        vec!["thinkthen.json", "--entry", "ready"],
        vec!["thinkthen.json", "ready"],
        vec!["ready"],
    ] {
        let actual = rows(&fixture.run(&args, "\"alpha\"\n\"evidence 5\"\n"));
        assert_eq!(actual.len(), 2);
        assert_eq!(actual[0]["answer"], false);
        assert_eq!(actual[1]["answer"], true);
    }
    std::fs::create_dir(fixture.0.join("thinkthen")).unwrap();
    fixture.write("thinkthen/ready.json", &question());
    let ambiguous = fixture.run(&["ready"], "");
    assert_eq!(ambiguous.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&ambiguous.stderr).contains("thinkthen.json and thinkthen/"));
    std::fs::remove_file(fixture.0.join("thinkthen.json")).unwrap();
    assert_eq!(rows(&fixture.run(&["ready"], "\"alpha\"\n")).len(), 1);
    for args in [
        vec!["thinkthen", "--entry", "ready"],
        vec!["thinkthen", "ready"],
    ] {
        assert_eq!(rows(&fixture.run(&args, "\"alpha\"\n")).len(), 1);
    }
    std::fs::write(fixture.0.join("input.jsonl"), "\"alpha\"\n\"evidence 5\"\n").unwrap();
    // A file with one entry takes input next; a folder takes an entry name next.
    assert_eq!(
        rows(&fixture.run(&["single.json", "input.jsonl"], "")).len(),
        2
    );
    assert_eq!(
        rows(&fixture.run(&["thinkthen", "ready", "input.jsonl"], "")).len(),
        2
    );
}

#[test]
fn toolbox_mistakes_are_usage_errors_that_name_the_file() {
    let fixture = Fixture::new();
    fixture.write(
        "two.json",
        &json!({"entries":{"ready":question(),"other":question()}}),
    );
    fixture.write("thinkthen.json", &json!({"entries":{"ready":question()}}));
    std::fs::create_dir(fixture.0.join("folder")).unwrap();
    for (args, file) in [
        (vec!["missing.json"], "missing.json"),
        (vec!["two.json", "raedy"], "two.json"),
        (vec!["two.json"], "two.json"),
        (vec!["two.json", "--entry", "../invalid"], "two.json"),
        (vec!["../invalid"], "thinkthen.json"),
        (vec!["folder"], "folder"),
        (vec!["folder", "../invalid"], "folder"),
        (vec!["folder", "absent"], "folder"),
    ] {
        let output = fixture.run(&args, "");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert_eq!(support::reported(&output), "usage.question", "{args:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains(&format!("toolbox {file}")), "{message}");
    }
}

#[test]
fn declared_pipeline_passes_function_rows_to_shell_and_back() {
    let fixture = Fixture::new();
    fixture.write("pipeline.json", &json!({"run":[question(), {"shell":["/bin/sh","-c", "while IFS= read -r line; do case \"$line\" in *'\"answer\":false'*) printf '%s\\n' '\"evidence 5\"';; *) exit 29;; esac; done"]}, question()]}));
    let actual = rows(&fixture.run(&["pipeline.json"], "\"alpha\"\n"));
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["answer"], true);
    assert_eq!(actual[0]["probability"], 0.77);
}

#[test]
fn shell_failure_keeps_its_status_and_stops_function_output() {
    let fixture = Fixture::new();
    fixture.write(
        "failure.json",
        &json!({"run":[{"shell":["/bin/sh","-c","exit 27"]},question()]}),
    );
    let output = fixture.run(&["failure.json"], "");
    assert_eq!(output.status.code(), Some(27));
    assert!(output.stdout.is_empty());
    fixture.write(
        "invalid.json",
        &json!({"run":[{"shell":["/bin/sh","-c","printf '%s\\n' not-json"]}, question()]}),
    );
    assert_eq!(fixture.run(&["invalid.json"], "").status.code(), Some(5));
}

#[test]
fn a_command_that_cannot_start_reports_the_system_cause() {
    let fixture = Fixture::new();
    let missing = fixture.0.join("missing-program");
    fixture.write("missing.json", &json!({"run":[{"shell":[missing]}]}));
    let cause = Command::new(&missing).spawn().unwrap_err();
    let output = fixture.run(&["missing.json"], "");
    assert_eq!(output.status.code(), Some(5));
    let expected = format!("the declared command could not be started: {cause}");
    let reported = String::from_utf8_lossy(&output.stderr);
    assert!(reported.contains(&expected), "{reported}");
}

#[test]
fn a_function_reads_a_shell_line_as_it_reads_the_same_input_line() {
    let fixture = Fixture::new();
    let nested = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let questions = [
        question(),
        json!({"question":{"function":"rank","question":"Ready?","levels":["low","high"]}}),
    ];
    for line in ["1e999", r#""\ud800""#, nested.as_str()] {
        for question in &questions {
            fixture.write("direct.json", &json!({"run":[question]}));
            let shell = json!({"shell":["/bin/sh","-c","printf '%s\\n' \"$1\"","line",line]});
            fixture.write("piped.json", &json!({"run":[shell, question]}));
            let input = format!("{line}\n");
            let direct = raw_rows(&fixture.run(&["direct.json", "--from", "jsonl"], &input));
            let piped = raw_rows(&fixture.run(&["piped.json"], ""));
            assert_eq!((direct.len(), piped.len()), (1, 1), "{line}");
            for (field, value) in &piped[0] {
                if field == "source" {
                    let mut left: Value =
                        serde_json::from_str(direct[0].get(field).unwrap()).unwrap();
                    let mut right: Value = serde_json::from_str(value).unwrap();
                    left.as_object_mut().unwrap().remove("service_identity");
                    right.as_object_mut().unwrap().remove("service_identity");
                    assert_eq!(left, right, "{line}: {field}");
                } else if field != "item" {
                    assert_eq!(direct[0].get(field), Some(value), "{line}: {field}");
                }
            }
            let item = piped[0].get("item").map(String::as_str);
            assert_eq!(item, Some(line));
        }
    }
}

#[test]
fn the_last_step_prints_plain_text_unchanged() {
    let fixture = Fixture::new();
    fixture.write(
        "count.json",
        &json!({"run":[question(), {"shell":["/bin/sh","-c","printf 'rows: '; wc -l | tr -d ' '; printf '\\n'"]}]}),
    );
    let output = fixture.run(&["count.json"], "\"alpha\"\n\"evidence 5\"\n");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "rows: 2\n\n");
    for (command, expected) in [
        ("printf 'refund'", "refund"),
        ("printf 'refund\\r\\n\\r\\nlast'", "refund\r\n\r\nlast"),
    ] {
        fixture.write(
            "text.json",
            &json!({"run":[{"shell":["/bin/sh","-c",command]}]}),
        );
        let output = fixture.run(&["text.json"], "");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{command}");
    }
}

#[test]
fn a_filter_row_reaches_the_next_step_as_one_json_line() {
    let fixture = Fixture::new();
    fixture.write(
        "kept.json",
        &json!({"run":[{"question":{"function":"filter","question":"Ready?"}}, {"shell":["cat"]}]}),
    );
    for ending in ["\n", "\r\n"] {
        let input = format!("\"alpha\"{ending}\"evidence 5\"{ending}");
        let actual = rows(&fixture.run(&["kept.json"], &input));
        assert_eq!(actual.len(), 1, "{ending:?}");
        assert_eq!(actual[0]["item"], "evidence 5");
        assert_eq!(actual[0]["answer"], true);
    }
}

#[test]
fn signals_terminate_the_interpreter_and_its_child() {
    for signal in ["-INT", "-TERM", "-HUP"] {
        let fixture = Fixture::new();
        fixture.write("interrupt.json", &json!({"run":[{"shell":["/bin/sh","-c","sleep 300 & child=$!; printf '%s\\n' \"$child\" >&2; wait \"$child\""]}, question()]}));
        let mut child = support::command()
            .current_dir(&fixture.0)
            .args([
                "run",
                "--allow-shell",
                "interrupt.json",
                "--backend",
                "stub",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let descendant = ready.trim().parse::<u32>().unwrap().to_string();
        let descendant = descendant.as_str();
        assert!(
            support::process::alive(descendant),
            "child exited before cancellation"
        );
        assert!(
            Command::new("kill")
                .args([signal, &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(130));
        assert!(output.stdout.is_empty());
        let live = support::process::alive(descendant);
        let field = if live {
            let field = support::process::evidence(&[descendant]);
            let _ = Command::new("kill").args(["-KILL", descendant]).status();
            field
        } else {
            String::new()
        };
        assert!(!live, "owned process survived command exit:\n{field}");
    }
}

#[test]
fn admission_finishes_before_any_declared_command_starts() {
    let fixture = Fixture::new();
    fixture.write("invalid.json", &json!({"run":[{"shell":["/bin/sh","-c","printf ran > marker"]},{"question":{"function":"choose","question":"Which?"}}]}));
    let rejected = fixture.run(&["invalid.json"], "");
    assert_eq!(rejected.status.code(), Some(2));
    assert_eq!(support::reported(&rejected), "usage.question");
    assert!(!fixture.0.join("marker").exists());
    for text in [
        r#"{"run":[],"run":[]}"#,
        r#"{"run":[]}"#,
        r#"{"run":[{"shell":[]}]}"#,
        r#"{"run":[{"run":[]}]}"#,
        r#"{"question":{"function":"decide","question":"Ready?"},"records":[]}"#,
    ] {
        std::fs::write(fixture.0.join("invalid.json"), text).unwrap();
        assert_eq!(
            fixture.run(&["invalid.json"], "").status.code(),
            Some(2),
            "{text}"
        );
    }
}

#[test]
fn shell_arguments_are_literal_and_text_lines_use_existing_framing() {
    let fixture = Fixture::new();
    fixture.write("literal.json", &json!({"run":[{"shell":["/usr/bin/printf","%s\n","{\"literal\":\"$HOME; touch marker\"}"]}]}));
    let actual = rows(&fixture.run(&["literal.json"], ""));
    assert_eq!(actual, vec![json!({"literal":"$HOME; touch marker"})]);
    assert!(!fixture.0.join("marker").exists());
    fixture.write("single.json", &question());
    let actual = rows(&fixture.run(&["single.json", "--from", "lines"], "alpha\nevidence 5\n"));
    assert_eq!(actual.len(), 2);
    assert_eq!(actual[0]["answer"], false);
    assert_eq!(actual[1]["answer"], true);
    assert_eq!(
        fixture.run(&["single.json"], "not-json\n").status.code(),
        Some(6)
    );
}

#[test]
fn downstream_success_closes_and_reaps_a_still_running_upstream() {
    let fixture = Fixture::new();
    assert!(
        Command::new("mkfifo")
            .arg(fixture.0.join("block"))
            .status()
            .unwrap()
            .success()
    );
    fixture.write("early.json", &json!({"run":[
        {"shell":["/bin/sh","-c","printf '%s\\n' \"$$\" >&2; printf '%s\\n' true; read value < block"]},
        {"shell":["/bin/sh","-c","read value; exit 0"]}
    ]}));
    let mut child = support::command()
        .current_dir(&fixture.0)
        .args(["run", "--allow-shell", "early.json", "--backend", "stub"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let upstream: u32 = ready.trim().parse().unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    // This is the direct upstream shell: it must also have been reaped.
    let upstream = upstream.to_string();
    assert!(
        support::process::state(&upstream).is_none(),
        "upstream was not reaped:\n{}",
        support::process::evidence(&[&upstream])
    );
}

#[test]
fn an_early_reader_drains_its_record_through_the_following_function() {
    let fixture = Fixture::new();
    fixture.write(
        "first.json",
        &json!({"run":[
            {"shell":["/bin/sh","-c","while :; do printf '%s\\n' '\"alpha\"'; done"]},
            {"shell":["/bin/sh","-c","read value; printf '%s\\n' \"$value\""]},
            question()
        ]}),
    );
    let actual = rows(&fixture.run(&["first.json"], ""));
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["answer"], false);
    assert_eq!(actual[0]["probability"], 0.47);
}

#[test]
fn an_early_reader_cancels_only_its_upstream_function_call() {
    let fixture = Fixture::new();
    fixture.write("first.json", &json!({"run":[
        question(),
        {"shell":["/bin/sh","-c","read value; case \"$value\" in *'\"answer\":false'*) printf '%s\\n' '\"evidence 5\"';; *) exit 29;; esac"]},
        question()
    ]}));
    let input = "\"alpha\"\n".repeat(4096);
    let actual = rows(&fixture.run(&["first.json"], &input));
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["answer"], true);
    assert_eq!(actual[0]["probability"], 0.77);
}

#[test]
fn a_failed_function_row_never_becomes_input_to_a_shell() {
    let fixture = Fixture::new();
    let mut request = question();
    request["question"]["field"] = json!("/missing");
    fixture.write(
        "failed.json",
        &json!({"run":[
            request,
            {"shell":["/bin/sh","-c","while IFS= read -r record; do printf ran > marker; done"]}
        ]}),
    );
    let output = fixture.run(&["failed.json"], "{\"present\":1}\n");
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(support::reported(&output), "record.missing");
    assert!(output.stdout.is_empty());
    assert!(!fixture.0.join("marker").exists());
}

#[test]
fn saved_numeric_bands_preserve_unsure_rows_without_a_verdict_exit() {
    let fixture = Fixture::new();
    fixture.write("band.json", &json!({"question":{"function":"decide","question":"Ready?","threshold":{"low":0.2,"high":0.8}}}));
    let output = fixture.run(&["band.json"], "\"alpha\"\n");
    let actual = rows(&output);
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["status"], "unsure");
    assert_eq!(actual[0]["probability"], 0.47);
    assert!(actual[0].get("answer").is_none());
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn global_evidence_replaces_saved_function_evidence_in_a_pipeline() {
    let fixture = Fixture::new();
    fixture.write("evidence.json", &json!({"run":[
        {"name":"stored","question":{"function":"decide","question":"Ready?","field":"/missing"}},
        {"shell":["cat"]}
    ]}));
    let output = fixture.run(
        &["evidence.json", "--field", "/body"],
        "{\"body\":\"chosen\"}\n",
    );
    let actual = rows(&output);
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0]["status"], "answered");
    assert_eq!(actual[0]["source"]["name"], "stored");
}

#[test]
fn question_toolboxes_share_sdk_admission_before_lookup_or_execution() {
    let fixture = Fixture::new();
    let malformed: Vec<String> = serde_json::from_str(include_str!(
        "../../../../conformance/toolbox/malformed.json"
    ))
    .unwrap();
    // Runs and annotation remain richer command entries, outside this subset.
    for text in malformed.iter().take(3) {
        std::fs::write(fixture.0.join("questions.json"), text).unwrap();
        let rejected = fixture.run(&["questions.json", "--entry", "topic"], "");
        assert_eq!(rejected.status.code(), Some(2), "{text}");
        assert_eq!(support::reported(&rejected), "usage.question", "{text}");
    }
}

#[test]
fn saved_function_steps_share_one_invocation_usage_summary() {
    let fixture = Fixture::new();
    fixture.write("steps.json", &json!({"run":[question(),question()]}));
    let output = fixture.run(&["steps.json", "--usage"], "\"evidence 5\"\n");
    assert_eq!(rows(&output).len(), 1);
    let summary: Value = String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|record| record["kind"] == "thinkthen.usage/1")
        .unwrap();
    assert_eq!(summary["status"], "completed");
    assert_eq!(summary["usage"]["attempts"], 2);
    assert_eq!(summary["usage"]["active_calls"], 0);
    assert_eq!(summary["usage"]["input_tokens"]["unknown_attempts"], 2);
}

#[test]
fn saved_function_steps_share_the_request_allowance() {
    let fixture = Fixture::new();
    fixture.write("steps.json", &json!({"run":[question(),question()]}));
    let output = fixture.run(
        &["steps.json", "--usage", "--max-requests", "1"],
        "\"evidence 5\"\n",
    );
    assert_eq!(output.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&output.stderr).contains("local.request-limit"));
    let summary: Value = String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|record| record["kind"] == "thinkthen.usage/1")
        .unwrap();
    assert_eq!(summary["usage"]["attempts"], 1);
    assert_eq!(summary["status"], "failed");
}

#[test]
fn a_record_refused_by_the_spent_allowance_in_an_earlier_step_ends_the_run_as_that_allowance() {
    // The first record's request fails with a retried 503 only once the second record's
    // request has arrived, so the second takes the last of two requests and the first's
    // retry is refused, before the second's answer: the first step gives a failed row first.
    let fixture = Fixture::new();
    fixture.write("steps.json", &json!({"run":[question(),question()]}));
    let (arrived, arrival) = std::sync::mpsc::channel();
    let arrival = std::sync::Mutex::new(arrival);
    let server = Loopback::start(move |request| {
        let body = request.json().unwrap();
        if body.to_string().contains("first") {
            let _ = arrival
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(60));
            return loopback::Reply::json(503, &json!({}));
        }
        let _ = arrived.send(());
        let answers: serde_json::Map<String, Value> = body["questions"]
            .as_object()
            .unwrap()
            .keys()
            .map(|key| (key.clone(), json!({"type":"noul","noul":0.9})))
            .collect();
        loopback::Reply::json(200, &json!({"answers":answers}))
    })
    .unwrap();
    let output = fixture.run_on(
        &server,
        &["steps.json", "--batch", "1", "--max-requests", "2"],
        "\"first\"\n\"second\"\n",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "{stderr}");
    assert!(stderr.contains("local.request-limit"), "{stderr}");
    assert_eq!(server.count(), 2);
}
