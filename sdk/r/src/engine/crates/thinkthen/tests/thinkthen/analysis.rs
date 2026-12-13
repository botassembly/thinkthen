#![cfg(test)]
//! Grading saved answers through the general call's `audit` operation.
use serde_json::{Value, json};
use thinkthen::{BackendName, Decide, Error, Language, OffsetUnit, Question, Settings, Step};

fn stub() -> thinkthen::Engine {
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap()
}

/// A saved run's manifest for `question`, whose identity and model come from
/// a row the stub answered for `text`.
fn manifest_for(question: impl Into<Question>, sample: &thinkthen::AnyRow) -> Value {
    let question: Question = question.into();
    json!({
        "version": 1,
        "question": question,
        "name": null,
        "question_identity": sample.source().question_identity(),
        "function": question.function(),
        "backend": "stub",
        "model": sample.source().model(),
        "input_representation": "text/v1",
        "offset_unit": "utf8",
        "expected_cases": [1, 2, 3, 4, 5, 6],
    })
}

fn manifest() -> Value {
    let question = Decide::new("Is it a refund?").unwrap();
    let sample = stub().run(&question, "refund").unwrap();
    manifest_for(question, &thinkthen::AnyRow::Decide(sample))
}

/// One saved row as its line holds it.
fn row(manifest: &Value, id: i64, status: &str, rest: &str) -> String {
    format!(
        r#"{{"function":{},"position":1,"id":{id},"source":{{"question_identity":{},"backend":"stub","model":{}}},"status":"{status}"{rest}}}"#,
        manifest["function"], manifest["question_identity"], manifest["model"]
    )
}

fn gold(manifest: &Value, id: i64, gold: Value) -> Value {
    json!({"case_id": id, "question_identity": manifest["question_identity"], "gold": gold})
}

/// The audit report for saved `rows`, each as its line holds it, and `key`.
fn audit(manifest: &Value, rows: &[String], key: &[Value]) -> Result<Value, Error> {
    let request = format!(
        r#"{{"operation": "audit", "manifest": {manifest}, "rows": [{}], "key": {}}}"#,
        rows.join(","),
        Value::from(key.to_vec())
    );
    let mut call = thinkthen::call(
        &request,
        || panic!("an audit needs no client"),
        Language::Rust,
        OffsetUnit::Utf8,
    )?;
    let Step::Result(report) = call.next_step()? else {
        panic!("an audit gives one report");
    };
    Ok(report)
}

fn unavailable(metric: &Value) -> bool {
    metric.get("reason").is_some()
}

#[test]
fn offline_audit_keeps_denominators_and_binary_probability_meaning() {
    let manifest = manifest();
    let rows = [
        row(&manifest, 3, "unsure", ",\"probability\":0.5"),
        row(
            &manifest,
            2,
            "answered",
            ",\"answer\":false,\"probability\":0.2",
        ),
        row(
            &manifest,
            1,
            "answered",
            ",\"answer\":true,\"probability\":0.9",
        ),
        row(
            &manifest,
            4,
            "failed",
            ",\"error\":{\"code\":\"record.missing\",\"message\":\"missing\"}",
        ),
        row(
            &manifest,
            6,
            "answered",
            ",\"answer\":true,\"probability\":1.0",
        ),
    ];
    let labels = [
        gold(&manifest, 1, json!(true)),
        gold(&manifest, 2, json!(false)),
        gold(&manifest, 3, json!(true)),
        gold(&manifest, 4, json!(false)),
        gold(&manifest, 5, json!(true)),
    ];
    let report = audit(&manifest, &rows, &labels).unwrap();
    let counts = &report["counts"];
    assert_eq!(counts["labeled_cases"], 5, "{report}");
    assert_eq!(counts["correct"], 2, "{report}");
    assert_eq!(counts["missing_results"], 1, "{report}");
    assert_eq!(counts["unlabeled_results"], 1, "{report}");
    assert_eq!(counts["unsure_labeled"], 1, "{report}");
    assert_eq!(counts["failed_labeled"], 1, "{report}");
    assert_eq!(report["coverage"], 0.4, "{report}");
    assert_eq!(report["answered_accuracy"], 1.0, "{report}");
    assert_eq!(report["auc"], 1.0, "{report}");
    assert_eq!(report["bins"][2]["observed_rate"], 0.0, "{report}");
    assert_eq!(report["bins"][5]["observed_rate"], 1.0, "{report}");
}

#[test]
fn exact_ids_duplicates_and_question_identity_are_checked() {
    let manifest = manifest();
    let a = row(
        &manifest,
        1,
        "answered",
        ",\"answer\":true,\"probability\":0.9",
    );
    assert!(audit(&manifest, &[a.clone(), a.clone()], &[]).is_err());
    let mut wrong = manifest.clone();
    wrong["question_identity"] = json!("wrong");
    assert!(audit(&wrong, &[], &[]).is_err());
    // A string ID never joins an integer one.
    let mut label = gold(&manifest, 1, json!(true));
    label["case_id"] = json!("1");
    assert!(audit(&manifest, &[a], &[label]).is_err());
}

#[test]
fn binary_auc_gives_half_credit_to_ties_and_no_value_for_one_class() {
    let manifest = manifest();
    let rows = [
        row(
            &manifest,
            1,
            "answered",
            ",\"answer\":true,\"probability\":0.5",
        ),
        row(
            &manifest,
            2,
            "answered",
            ",\"answer\":true,\"probability\":0.5",
        ),
    ];
    let both = [
        gold(&manifest, 1, json!(true)),
        gold(&manifest, 2, json!(false)),
    ];
    let report = audit(&manifest, &rows, &both).unwrap();
    assert_eq!(report["auc"], 0.5, "{report}");
    let one = [
        gold(&manifest, 1, json!(true)),
        gold(&manifest, 2, json!(true)),
    ];
    let report = audit(&manifest, &rows, &one).unwrap();
    assert!(unavailable(&report["auc"]), "{report}");
    let report = audit(&manifest, &[], &[]).unwrap();
    assert!(unavailable(&report["coverage"]), "{report}");
}

/// A key entry's null gold labels a find-none case; a missing gold leaves the
/// case unlabeled.
#[test]
fn find_none_false_none_and_unknown_winners_remain_distinct() {
    let question = thinkthen::Find::new("Which line fits?").unwrap();
    let sample = stub().run(&question, "first\nsecond").unwrap();
    let manifest = manifest_for(question, &thinkthen::AnyRow::Find(sample));
    let rows = [
        row(
            &manifest,
            1,
            "answered",
            ",\"answer\":null,\"probability\":0.9",
        ),
        row(
            &manifest,
            2,
            "answered",
            ",\"answer\":null,\"probability\":0.8",
        ),
        row(&manifest, 3, "unsure", ",\"probability\":0.4"),
    ];
    let mut unlabeled = gold(&manifest, 4, Value::Null);
    unlabeled.as_object_mut().unwrap().remove("gold");
    let labels = [
        gold(&manifest, 1, Value::Null),
        gold(&manifest, 2, json!({"start": 0, "end": 5})),
        gold(&manifest, 3, Value::Null),
        unlabeled,
    ];
    let report = audit(&manifest, &rows, &labels).unwrap();
    let counts = &report["counts"];
    assert_eq!(counts["labeled_cases"], 3, "{report}");
    assert_eq!(counts["gold_none"], 2, "{report}");
    assert_eq!(counts["correct_none"], 1, "{report}");
    assert_eq!(counts["false_none"], 1, "{report}");
    assert_eq!(counts["unsure_labeled"], 1, "{report}");
    assert_eq!(counts["excluded_unknown_winner"], 1, "{report}");
    assert_eq!(report["bins"][8]["observed_rate"], 0.0, "{report}");
    assert_eq!(report["bins"][9]["observed_rate"], 1.0, "{report}");
}

#[test]
fn caller_items_and_a_filter_rows_kept_are_admitted_and_a_kept_that_disagrees_is_refused() {
    let question = thinkthen::Filter::new("Keep it?").unwrap();
    let engine = stub();
    let request = thinkthen::Request::new(question.clone());
    let call = engine.open_request(&request, OffsetUnit::Utf8).unwrap();
    let sender = call.sender();
    sender.send(thinkthen::Record::text("first")).unwrap();
    sender.close();
    let sample = call.rows().next().unwrap().unwrap();
    let mut value = serde_json::to_value(&sample).unwrap();
    value["id"] = json!(1);
    let manifest = manifest_for(question, &sample);
    let saved = value.to_string();
    let saved = saved.strip_suffix('}').unwrap();
    let with_item = format!("{saved},\"item\":{{\"text\":\"first\"}}}}");
    assert!(serde_json::from_str::<thinkthen::AnyRow>(&with_item).is_ok());
    let report = audit(&manifest, &[with_item], &[]).unwrap();
    assert_eq!(report["counts"]["unlabeled_results"], 1, "{report}");
    // A filter row saved as a general call gives it says whether it was kept.
    let kept = value["status"] == "answered" && value["answer"] == true;
    let with_kept =
        |kept: bool| format!("{saved},\"item\":{{\"text\":\"first\"}},\"kept\":{kept}}}");
    assert!(serde_json::from_str::<thinkthen::AnyRow>(&with_kept(kept)).is_err());
    assert!(audit(&manifest, &[with_kept(kept)], &[]).is_ok());
    assert!(audit(&manifest, &[with_kept(!kept)], &[]).is_err());
}

#[test]
fn explicit_candidate_map_grades_identity_without_matching_display_text() {
    let question = thinkthen::Find::new("Which line fits?").unwrap();
    let sample = stub().run(&question, "same\nsame").unwrap();
    let manifest = manifest_for(question, &thinkthen::AnyRow::Find(sample));
    let line = row(
        &manifest,
        1,
        "answered",
        r#","answer":{"text":"same","start":5,"end":9},"probability":1.0"#,
    );
    let mut key = gold(&manifest, 1, json!({"candidate_id": "second"}));
    key["candidates"] = json!([{"id": "first", "start": 0, "end": 4},
        {"id": "second", "start": 5, "end": 9}]);
    let report = audit(
        &manifest,
        std::slice::from_ref(&line),
        std::slice::from_ref(&key),
    )
    .unwrap();
    assert_eq!(report["counts"]["correct"], 1, "{report}");
    assert_eq!(report["bins"][9]["count"], 1, "{report}");
    let mut ambiguous = key.clone();
    ambiguous["candidates"][1]["start"] = json!(0);
    ambiguous["candidates"][1]["end"] = json!(4);
    assert!(audit(&manifest, std::slice::from_ref(&line), &[ambiguous]).is_err());
    let mut duplicate = key;
    let first = duplicate["candidates"][0].clone();
    duplicate["candidates"].as_array_mut().unwrap().push(first);
    assert!(audit(&manifest, std::slice::from_ref(&line), &[duplicate]).is_err());
    let duplicate_field = line.replace("\"id\":1", "\"id\":2,\"id\":1");
    assert!(audit(&manifest, &[duplicate_field], &[]).is_err());
}

#[test]
fn choose_grades_only_labels_in_the_admitted_domain() {
    let question = thinkthen::Choose::with_strings("Which?", ["first", "second"]).unwrap();
    let sample = stub().run(&question, "first").unwrap();
    let mut value = serde_json::to_value(&sample).unwrap();
    let manifest = manifest_for(question, &thinkthen::AnyRow::Choose(sample));
    value["id"] = json!(1);
    value["answer"] = json!("first");
    value["probability"] = json!(0.9);
    let line = value.to_string();
    let report = audit(
        &manifest,
        std::slice::from_ref(&line),
        &[gold(&manifest, 1, json!("first"))],
    )
    .unwrap();
    assert_eq!(report["counts"]["correct"], 1, "{report}");
    assert_eq!(report["bins"][9]["observed_rate"], 1.0, "{report}");
    assert!(unavailable(&report["auc"]), "{report}");
    let outside = gold(&manifest, 1, json!("not-an-option"));
    assert!(audit(&manifest, &[line], &[outside]).is_err());
}
