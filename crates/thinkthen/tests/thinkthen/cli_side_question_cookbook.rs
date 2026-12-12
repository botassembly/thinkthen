#![cfg(test)]
//! The side-question how-to replays offline from its saved answers, and every
//! number the page shows is the one the replay gives.
#![cfg(feature = "command")]
use crate::support;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;

const PAGE: &str = "site/src/content/docs/how-tos/improve-a-weak-question-with-side-questions.mdx";
const SKILL: &str = "site/src/content/docs/command-line/experiment-skill.mdx";
const EXAMPLE: &str = "site/examples/side-questions-civic";
/// Jev's price per input token, as the page states it.
const PRICE: f64 = 0.042e-6;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

struct Replay {
    directory: tempfile::TempDir,
}

impl Replay {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        copy(&repository().join(EXAMPLE), &directory.path().join("civic"));
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join("civic").join(name)
    }

    fn command(&self, args: &[&str]) -> Output {
        // No key and no configuration: only saved answers can answer.
        support::command()
            .current_dir(self.path(""))
            .env("HOME", self.directory.path().join("home"))
            .args(args)
            .output()
            .unwrap()
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.path(name))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Write the label file from the answers and the plain question.
    fn labels(&self) {
        let question = std::fs::read_to_string(self.path("question.json")).unwrap();
        let labels = self.command(&[
            "review",
            "labels",
            "answers.jsonl",
            "--output",
            "labels.jsonl",
            "--question",
            question.trim(),
        ]);
        assert_eq!(labels.status.code(), Some(0), "{labels:?}");
    }

    /// Run one round's list offline, as the page does, and return its report.
    fn round(&self, round: usize) -> Value {
        std::fs::copy(
            self.path(&format!("round-{round}.json")),
            self.path("civic.json"),
        )
        .unwrap();
        let report = report(&self.command(&["experiment", "run", "civic.json", "--offline"]));
        assert_eq!(report["asked"], 0, "{report}");
        assert_eq!(report["usage"]["attempts"], 0);
        report
    }
}

fn report(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// A share as jq's `pct` in summary.jq prints it.
fn pct(value: &Value) -> f64 {
    (value.as_f64().unwrap() * 1000.0).round() / 10.0
}

/// What `jq -f summary.jq` prints for a report.
fn summary(report: &Value) -> String {
    let fit = &report["fit"];
    let gain = &fit["paired_gain"]["balanced_accuracy"];
    let interval = gain["interval_95"].as_array().unwrap();
    let mut text = format!(
        "{{\n  \"part\": {},\n  \"cases\": {},\n  \"main\": {},\n  \"combined\": {},\n  \
         \"gain\": [\n    {},\n    {},\n    {}\n  ],\n  \"recommendation\": {},\n  \"negligible\": {}",
        fit["scored_part"],
        fit["scored_cases"],
        pct(&fit["main"]["balanced_accuracy"]),
        pct(&fit["combined"]["balanced_accuracy"]),
        pct(&gain["estimate"]),
        pct(&interval[0]),
        pct(&interval[1]),
        fit["recommendation"],
        names(&fit["negligible_weight"], "\n  "),
    );
    if let Some(wrong) = fit.get("wrong") {
        text += &format!(",\n  \"wrong\": {}", wrong.as_array().unwrap().len());
    }
    text + "\n}"
}

/// A list of names as jq prints it, pretty at the given indent.
fn names(list: &Value, indent: &str) -> String {
    let list = list.as_array().unwrap();
    if list.is_empty() {
        return "[]".into();
    }
    let items = list
        .iter()
        .map(|name| format!("{indent}  {name}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{items}{indent}]")
}

/// What `jq -c '{combined, negligible}'` prints after summary.jq.
fn short(report: &Value) -> String {
    format!(
        "{{\"combined\":{},\"negligible\":{}}}",
        pct(&report["fit"]["combined"]["balanced_accuracy"]),
        report["fit"]["negligible_weight"]
    )
}

fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[test]
fn the_side_question_page_shows_what_its_saved_answers_replay() {
    let page = std::fs::read_to_string(repository().join(PAGE)).unwrap();
    let mut shown = Vec::<String>::new();
    let replay = Replay::new();

    // Step 1: the label file comes from the answers and the plain question.
    replay.labels();
    let held_out: Vec<i64> =
        serde_json::from_slice(&std::fs::read(replay.path("held-out.json")).unwrap()).unwrap();
    assert_eq!(held_out.len(), 60);
    assert_eq!(replay.lines("labels.jsonl").len(), 240);

    // Step 2: the plain question's saved answers beside the reviewed ones.
    let reviewed = replay
        .lines("answers.jsonl")
        .into_iter()
        .map(|line| (line["id"].as_i64().unwrap(), line["answer"].clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let plain = replay.lines("plain.jsonl");
    assert_eq!(plain.len(), 180);
    assert!(
        plain
            .iter()
            .all(|line| !held_out.contains(&line["id"].as_i64().unwrap()))
    );
    let mistakes = plain
        .iter()
        .filter(|line| line["answer"] != reviewed[&line["id"].as_i64().unwrap()])
        .collect::<Vec<_>>();
    let said_yes = mistakes
        .iter()
        .filter(|line| line["answer"] == true)
        .count();
    let said_no = mistakes.len() - said_yes;
    shown.push(format!(
        "[{{\"said\":false,\"count\":{said_no}}},{{\"said\":true,\"count\":{said_yes}}}]"
    ));
    shown.push(format!(
        "{} of the 180 are wrong: {said_yes} wrong yeses and {said_no} missed yeses.",
        mistakes.len()
    ));

    // Steps 4 to 6: every round replays from saved answers alone.
    let first = replay.round(1);
    shown.push(summary(&first));
    let fit = &first["fit"];
    let gain = &fit["paired_gain"]["balanced_accuracy"];
    shown.push(format!(
        "the plain question at its fitted bar gets {}% balanced accuracy and the rule {}%, \
         a gain of {} points with a 95% interval from +{} to +{}.",
        pct(&fit["main"]["balanced_accuracy"]),
        pct(&fit["combined"]["balanced_accuracy"]),
        pct(&gain["estimate"]),
        pct(&gain["interval_95"][0]),
        pct(&gain["interval_95"][1]),
    ));
    let wrong = fit["wrong"]
        .as_array()
        .unwrap()
        .iter()
        .map(|miss| {
            format!(
                "{{\"id\":{},\"gold\":{},\"main_correct\":{}}}",
                miss["id"], miss["gold"], miss["main_correct"]
            )
        })
        .collect::<Vec<_>>();
    shown.push(wrong.join("\n"));
    let second = replay.round(2);
    shown.push(summary(&second));
    shown.push(short(&replay.round(3)));
    let fourth = replay.round(4);
    let weights = fourth["fit"]["rule"]["weights"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, weight)| {
            format!(
                "  \"{name}\": {}",
                (weight.as_f64().unwrap() * 100.0).round() / 100.0
            )
        })
        .collect::<Vec<_>>();
    shown.push(format!(
        "{}\n{{\n{}\n}}",
        short(&fourth),
        weights.join(",\n")
    ));

    // Step 7: the held-out part is scored once, from saved answers too.
    let freeze = report(&replay.command(&["experiment", "freeze", "civic.json", "--offline"]));
    assert_eq!(freeze["asked"], 0);
    assert_eq!(freeze["fit"]["scored_part"], "held_out");
    shown.push(summary(&freeze));
    let fit = &freeze["fit"];
    let gain = &fit["paired_gain"]["balanced_accuracy"];
    shown.push(format!(
        "the plain question gets {}% and the rule {}%, a gain of {} points. \
         But the interval runs from {} to +{}",
        pct(&fit["main"]["balanced_accuracy"]),
        pct(&fit["combined"]["balanced_accuracy"]),
        pct(&gain["estimate"]),
        pct(&gain["interval_95"][0])
            .to_string()
            .replace('-', "\u{2212}"),
        pct(&gain["interval_95"][1]),
    ));
    let again = replay.command(&["experiment", "freeze", "civic.json", "--offline"]);
    assert_eq!(again.status.code(), Some(2), "{again:?}");

    // The cost lines come from the saved usage of the steps that asked the model.
    let usage = replay.lines("usage.jsonl");
    let steps = usage
        .iter()
        .map(|line| line["step"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(steps, ["plain", "run-1", "run-2", "freeze"]);
    let tokens = |line: &Value| line["usage"]["input_tokens"]["reported"].as_u64().unwrap();
    let requests = |line: &Value| line["usage"]["attempts"].as_u64().unwrap();
    shown.push(format!(
        "It took {} requests and {} input tokens.",
        requests(&usage[0]),
        thousands(tokens(&usage[0]))
    ));
    let total_tokens = usage.iter().map(tokens).sum::<u64>();
    shown.push(format!(
        "used {} requests and {} input tokens, ${:.3} at Jev's price",
        usage.iter().map(requests).sum::<u64>(),
        thousands(total_tokens),
        total_tokens as f64 * PRICE
    ));
    let rule_cost = usage[3]["cost"].as_f64().unwrap();
    assert!((rule_cost - tokens(&usage[3]) as f64 * PRICE).abs() < 1e-12);
    let rule_each = rule_cost / usage[3]["asked"].as_f64().unwrap();
    let plain_cost = tokens(&usage[0]) as f64 * PRICE;
    let plain_each = plain_cost / 180.0;
    shown.push(format!(
        "for ${rule_cost:.4}, so the rule costs ${:.4} per 1,000 statements. \
         The plain question cost ${plain_cost:.4} for 180, or ${:.4} per 1,000.",
        rule_each * 1000.0,
        plain_each * 1000.0
    ));
    assert_eq!((rule_each / plain_each).round(), 5.0);
    shown.push("The rule costs about five times as much".into());

    // The skill page tells agents to save the same filter the example folder holds.
    let filter = std::fs::read_to_string(replay.path("summary.jq")).unwrap();
    let skill = std::fs::read_to_string(repository().join(SKILL)).unwrap();
    assert!(
        skill.contains(&format!("```text\n{filter}```")),
        "the skill page's summary.jq differs"
    );

    for text in &shown {
        assert!(page.contains(text.as_str()), "the page lacks:\n{text}");
    }
}

/// A saved answer is reused only about the statement text it was asked
/// about: an edited development statement keeps its ID but not its answers,
/// so the offline replay names it rather than score its old answer.
#[test]
fn an_edited_statement_is_not_answered_from_its_old_text() {
    let replay = Replay::new();
    replay.labels();
    std::fs::copy(replay.path("round-1.json"), replay.path("civic.json")).unwrap();
    let statements = std::fs::read_to_string(replay.path("statements.jsonl")).unwrap();
    let (first, rest) = statements.split_once('\n').unwrap();
    let mut edited: Value = serde_json::from_str(first).unwrap();
    assert_eq!(edited["id"], 21, "a development statement: {edited}");
    edited["text"] = "The weather was mild on the day the samples were shipped.".into();
    std::fs::write(replay.path("statements.jsonl"), format!("{edited}\n{rest}")).unwrap();
    let refused = replay.command(&["experiment", "run", "civic.json", "--offline"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(support::reported(&refused), "usage.saved-answers");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("for 1 records, such as record 21"),
        "{stderr}"
    );
}

#[test]
fn the_general_call_runs_the_cookbook_experiment_to_the_same_report() {
    let replay = Replay::new();
    replay.labels();
    std::fs::copy(replay.path("round-1.json"), replay.path("civic.json")).unwrap();
    let command = report(&replay.command(&["experiment", "run", "civic.json", "--offline"]));
    let request = serde_json::json!({"operation": "experiment", "action": "run",
        "spec": "civic.json", "offline": true});
    std::fs::write(replay.path("request.json"), request.to_string()).unwrap();
    let called = replay.command(&["call", "request.json"]);
    assert_eq!(called.status.code(), Some(0), "{called:?}");
    let stdout = String::from_utf8(called.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let called: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(called, command);
    assert_eq!(called["fit"]["scored_part"], "check");
    support::assert_described("experiment", &called);
}
