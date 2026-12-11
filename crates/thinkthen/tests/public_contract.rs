#![cfg(test)]
//! Admission and record failures keep distinct public codes.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;
use thinkthen::{BackendName, Code, Decide, Key, Record, Retry, Settings};

#[test]
fn settings_admission_preserves_distinct_codes() {
    for (raw, code) in [
        ("{", "usage.settings"),
        (r#"{"backend":"unknown"}"#, "usage.backend"),
        (r#"{"backend":"stub","batch":0}"#, "usage.batch"),
        (r#"{"backend":"stub","batch":1.5}"#, "usage.batch"),
        (r#"{"backend":"stub","unexpected":true}"#, "usage.settings"),
    ] {
        assert_eq!(Settings::from_json(raw).unwrap_err().code().as_str(), code);
    }
    let error = Settings::default().engine(|_| None).unwrap_err();
    assert_eq!(error.code().as_str(), "usage.key-missing");
}
#[test]
fn scalar_record_and_transport_failures_are_call_errors() {
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    let question = Decide::new("Ready?").unwrap();
    let error = engine.run(&question, Record::from_json("{")).unwrap_err();
    assert_eq!(error.code().as_str(), "record.json");
    let unavailable = loopback::UnavailableBackend::new().unwrap();
    let engine = Settings::default()
        .url(unavailable.base())
        .api_key(Key::new(loopback::KEY).unwrap())
        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(2)).unwrap())
        .engine(|_| None)
        .unwrap();
    let error = engine.run(&question, Record::text("alpha")).unwrap_err();
    assert_eq!(error.code().as_str(), "backend.transport");
}
#[test]
fn diagnostic_controls_are_escaped_once_before_host_translation() {
    for (control, escaped) in [
        ("\0", "\\u0000"),
        ("\n", "\\n"),
        ("\t", "\\t"),
        ("\r", "\\r"),
        ("\u{1b}", "\\u001b"),
        ("\u{7f}", "\\u007f"),
        ("\u{85}", "\\u0085"),
    ] {
        let raw = serde_json::json!({"question":{"function":"decide","question":"Ready?",format!("x{control}suffix"):true}});
        let error = thinkthen::Request::from_json(&raw.to_string()).unwrap_err();
        let message = error.to_string();
        assert_eq!(error.code().as_str(), "usage.question");
        assert!(!message.contains(control), "{message:?}");
        assert!(message.contains(escaped), "{message:?}");
        assert_eq!(serde_json::to_value(error).unwrap()["message"], message);
    }
}

#[test]
fn shared_usage_diagnostics_name_the_path_shape_and_safe_received_value() {
    let cases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../conformance/public-contract/usage-admission.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        assert_eq!(case["kind"], "admission");
        let input = case["input"].to_string();
        let error = match case["boundary"].as_str().unwrap() {
            "question" => thinkthen::Question::from_json(&input).unwrap_err(),
            "toolbox" => thinkthen::questions::Toolbox::from_json(&input).unwrap_err(),
            "settings" => Settings::from_json(&input).unwrap_err(),
            _ => unreachable!(),
        };
        #[cfg(feature = "layer")]
        if case["boundary"] == "settings" {
            let sql = thinkthen::layer::sql_settings(&input).unwrap_err();
            assert_eq!(sql, error);
        }
        assert_eq!(
            error.code().as_str(),
            case["code"].as_str().unwrap(),
            "{}",
            case["name"]
        );
        if let Some(message) = case["message"].as_str() {
            assert_eq!(error.message(), message, "{}", case["name"]);
        }
        if let Some(parts) = case["contains"].as_array() {
            for part in parts {
                assert!(
                    error.message().contains(part.as_str().unwrap()),
                    "{}: {error}",
                    case["name"]
                );
            }
        }
        assert!(!error.message().contains("secret-placeholder"));
    }
}

#[test]
fn usage_diagnostics_redact_payloads_and_bound_unknown_names() {
    let secret = format!("private-{}", "x".repeat(1000));
    for field in ["batch", "retry", "api_key"] {
        let value = if field == "api_key" {
            serde_json::json!([secret])
        } else {
            serde_json::json!(secret)
        };
        let error =
            Settings::from_json(&serde_json::json!({field: value}).to_string()).unwrap_err();
        assert!(!error.message().contains(&secret));
        assert!(error.message().len() < 512, "{error}");
    }
    for field in [
        format!("{secret}: expected "),
        format!("{secret}`, expected `spoof"),
    ] {
        let error = thinkthen::Question::from_json(
            &serde_json::json!({"function":"decide","question":"Ready?",field:true}).to_string(),
        )
        .unwrap_err();
        assert!(!error.message().contains(&secret));
        assert!(error.message().len() < 512, "{error}");
    }
}

#[test]
fn invalid_numeric_credentials_are_never_rendered() {
    let error = Settings::from_json(r#"{"api_key":123456789}"#).unwrap_err();
    assert!(!error.message().contains("123456789"));
    assert!(error.message().contains("settings.api_key:"));
    assert!(error.message().contains("contents redacted"));
}

#[test]
fn duplicate_toolbox_names_keep_their_actionable_shared_diagnostic() {
    let error = thinkthen::questions::Toolbox::from_json(r#"{"entries":{"ready":{"question":{"function":"decide","question":"Ready?"}},"ready":{"question":{"function":"decide","question":"Ready?"}}}}"#).unwrap_err();
    assert_eq!(
        error.message(),
        "toolbox.entries.names: expected unique question names; received a repeated name"
    );
}

#[test]
fn typed_admission_identifies_fields_without_disclosing_values() {
    let errors = [
        thinkthen::Decide::new(" ").unwrap_err(),
        thinkthen::Score::with_strings("Ready?", ["only"]).unwrap_err(),
        thinkthen::Tag::with_strings("Ready?", ["same", "same"]).unwrap_err(),
        "secret-placeholder"
            .parse::<thinkthen::Pointer>()
            .unwrap_err(),
        thinkthen::Cut::new(0.0).unwrap_err(),
    ];
    for (error, field) in errors
        .iter()
        .zip(["question", "levels", "labels", "field", "threshold"])
    {
        assert!(
            error.message().starts_with(&format!("{field}: expected ")),
            "{error}"
        );
        assert!(error.message().contains("; received "), "{error}");
        assert!(!error.message().contains("secret-placeholder"));
    }
}

#[cfg(feature = "layer")]
#[test]
fn native_builder_setters_report_the_field_and_preserve_the_question() {
    use thinkthen::{FunctionName, layer::QuestionBuilder};
    let mut question = QuestionBuilder::new(FunctionName::Score, "Priority?").unwrap();
    question.add_item(FunctionName::Score, "low").unwrap();
    question.add_item(FunctionName::Score, "high").unwrap();
    for (error, field) in [
        (question.set_cut(0.5).unwrap_err(), "threshold"),
        (question.set_top(1).unwrap_err(), "top"),
        (
            question
                .add_item(FunctionName::Tag, "private-placeholder")
                .unwrap_err(),
            "domain",
        ),
    ] {
        assert!(
            error.message().starts_with(&format!("{field}: expected ")),
            "{error}"
        );
        assert!(error.message().contains("; received "), "{error}");
        assert!(!error.message().contains("private-placeholder"));
    }
    assert_eq!(question.build().unwrap().function(), FunctionName::Score);
    let error = "private-placeholder".parse::<BackendName>().unwrap_err();
    assert!(
        error
            .message()
            .contains("unknown value \"private-placeholder\""),
        "{error}"
    );
    assert!(error.message().contains("did you mean"));
}

#[cfg(feature = "layer")]
#[test]
fn sql_relation_admission_identifies_the_rule_and_field() {
    for (field, expected) in [
        ("relation", "a string"),
        ("source", "a string"),
        ("target", "a string"),
        ("reads", "a string"),
        ("either", "a boolean"),
    ] {
        let mut rule = serde_json::json!({"relation":"supports","source":"fact","target":"claim"});
        rule[field] = serde_json::json!(1);
        let input = serde_json::json!({"function":"relate","rules":[rule]});
        let error = thinkthen::layer::sql_question(&input.to_string()).unwrap_err();
        assert_eq!(error.code().as_str(), "usage.question");
        assert_eq!(
            error.message(),
            format!("question.rules[0].{field}: expected {expected}; received integer `1`")
        );
    }
}

/// The library's refusal of a general request.
fn refusal(request: &Value) -> thinkthen::Error {
    let opened = thinkthen::call(
        &request.to_string(),
        || Settings::default().engine(|_| None),
        thinkthen::Language::C,
        thinkthen::OffsetUnit::Utf8,
    );
    match opened.and_then(|mut call| call.next_step()) {
        Err(error) => error,
        Ok(_) => panic!("{request} was not refused"),
    }
}

/// A saved question's refusal in the case's language, read from definitions
/// and from saved text, with a client in that language and with none: each
/// gives the same error.
/// Read the case's saved toolbox in each language it names and check the
/// refusal's code and that language's words. A language that reads through
/// the general call does so with a client in that language and with none, from
/// definitions and from saved text; C and C++ read the saved text through the
/// toolbox reader, which knows no caller's language.
fn saved_refusals(case: &Value) {
    let entries: serde_json::Map<String, Value> = (case["toolbox"].as_object().unwrap().iter())
        .map(|(name, question)| (name.clone(), serde_json::json!({"question": question})))
        .collect();
    let saved = serde_json::json!({"entries": entries}).to_string();
    for (name, message) in case["messages"].as_object().unwrap() {
        let mut errors = Vec::new();
        if name == "c" || name == "cpp" {
            errors.push(thinkthen::questions::Toolbox::from_json(&saved).unwrap_err());
        } else {
            let language: thinkthen::Language =
                serde_json::from_value(Value::String(name.clone())).unwrap();
            for read in [
                serde_json::json!({"questions": case["toolbox"], "save": false}),
                serde_json::json!({"saved": saved}),
            ] {
                let mut request = read;
                request["operation"] = "toolbox".into();
                request["select"] = case["select"].clone();
                let opened = thinkthen::call(
                    &request.to_string(),
                    || Settings::default().engine(|_| None),
                    language,
                    thinkthen::OffsetUnit::Utf8,
                );
                errors.push(opened.and_then(|mut call| call.next_step()).unwrap_err());
                request["language"] = name.as_str().into();
                let opened =
                    thinkthen::Allowed::default().call_without_client(&request.to_string());
                errors.push(opened.and_then(|mut call| call.next_step()).unwrap_err());
            }
        }
        for error in &errors {
            assert_eq!(
                (error.code().as_str(), error.message()),
                (case["code"].as_str().unwrap(), message.as_str().unwrap()),
                "{}: {name}",
                case["name"]
            );
        }
    }
}

#[test]
fn layer_refusals_are_the_cores_code_and_words() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../conformance/public-contract/layer-refusals.json"
    ))
    .unwrap();
    let listed: Value =
        serde_json::from_str(include_str!("../../../schemas/layer-sites.json")).unwrap();
    let mut sites = BTreeSet::new();
    for case in fixture["cases"].as_array().unwrap() {
        let error = match case["boundary"].as_str().unwrap() {
            "toolbox" => {
                let toolbox = case.get("toolbox").unwrap_or(&fixture["toolbox"]);
                refusal(&serde_json::json!({
                    "operation": "toolbox", "questions": toolbox,
                    "save": false, "select": case["select"],
                }))
            }
            "saved" => {
                saved_refusals(case);
                continue;
            }
            "layer" => {
                let site: thinkthen::LayerSite =
                    serde_json::from_value(case["site"].clone()).unwrap();
                sites.insert(site.as_str());
                let entry = listed
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["site"] == case["site"])
                    .unwrap();
                assert_eq!(entry["code"], case["code"], "{}", case["name"]);
                let mut request = serde_json::json!({
                    "code": case["code"], "language": "go", "site": case["site"],
                });
                if let Some(name) = case["entry"].as_str() {
                    request["name"] = name.into();
                }
                #[cfg(feature = "layer")]
                assert_eq!(
                    thinkthen::layer::layer_error_json(&request.to_string()),
                    site.error(case["entry"].as_str()).unwrap()
                );
                site.error(case["entry"].as_str()).unwrap()
            }
            _ => unreachable!(),
        };
        assert_eq!(error.code().as_str(), case["code"], "{}", case["name"]);
        assert_eq!(error.message(), case["message"], "{}", case["name"]);
    }
    let every: BTreeSet<_> = thinkthen::LayerSite::ALL
        .iter()
        .map(|site| site.as_str())
        .collect();
    assert_eq!(sites, every, "each site has a shared case");
}

#[cfg(feature = "layer")]
#[test]
fn layer_sites_refuse_an_unknown_site_another_code_or_a_wrong_name() {
    for request in [
        r#"{"code": "usage.name", "language": "go", "site": "toolbox_name", "name": "x"}"#,
        r#"{"code": "usage.argument", "language": "go", "site": "form_name", "name": "x"}"#,
        r#"{"code": "usage.name", "language": "go", "site": "form_name"}"#,
        r#"{"code": "usage.question", "language": "go", "site": "answer_label", "name": "x"}"#,
        r#"{"code": "usage.name", "language": "go", "name": "x"}"#,
    ] {
        let error = thinkthen::layer::layer_error_json(request);
        assert_eq!(error.code(), Code::UsageArgument, "{request}: {error}");
    }
}

#[test]
fn toolbox_select_reads_only_the_selected_entry() {
    let questions = serde_json::json!({
        "ready": {"function": "decide", "question": "Ready?"},
        "broken": {"function": "decide"},
    });
    let saved = serde_json::json!({"entries": {
        "ready": {"question": questions["ready"]},
        "broken": {"question": questions["broken"]},
    }})
    .to_string();
    for set in [
        serde_json::json!({"questions": questions, "save": false}),
        serde_json::json!({"saved": saved}),
    ] {
        let mut request = set.clone();
        request["operation"] = "toolbox".into();
        request["select"] = serde_json::json!({"name": "ready", "function": "decide"});
        let mut call = thinkthen::call(
            &request.to_string(),
            || Settings::default().engine(|_| None),
            thinkthen::Language::C,
            thinkthen::OffsetUnit::Utf8,
        )
        .unwrap();
        let thinkthen::Step::Result(result) = call.next_step().unwrap() else {
            panic!("{request} gave no result");
        };
        assert_eq!(
            result["questions"]["ready"]["function"], "decide",
            "{request}"
        );
        request["select"]["name"] = "broken".into();
        assert_eq!(refusal(&request).code(), Code::UsageQuestion, "{request}");
    }
}

/// A database's settings are admitted before any credential is read: settings or a selection
/// the administrator refuses ask the environment for the backend's name at most, and a
/// backend the settings name asks it for nothing.
#[cfg(feature = "layer")]
#[test]
fn sql_settings_a_database_refuses_never_read_a_credential_variable() {
    use thinkthen::layer::sql_settings_with_policy;
    // A setting a database's caller may not choose is refused before anything is read.
    for field in ["url", "api_key", "key_source", "max_requests"] {
        let error =
            sql_settings_with_policy(&format!("{{\"{field}\":null}}"), Some("stub:*"), |name| {
                panic!("refused SQL settings read {name}")
            })
            .unwrap_err();
        assert_eq!(error.code().as_str(), "usage.settings", "{field}");
    }
    let stub = r#"{"backend":"stub"}"#;
    for (settings, policy, named, code) in [
        (stub, None, None, "usage.sql-selection"),
        ("{}", Some(""), None, "usage.sql-selection"),
        ("{}", Some("null"), None, "usage.sql-policy"),
        (stub, Some(r#"{"stub":"stub"}"#), None, "usage.sql-policy"),
        (
            "{}",
            Some("systemone:*"),
            Some("stub"),
            "usage.sql-selection",
        ),
        (
            "{}",
            Some("stub:*"),
            Some("unknown-backend"),
            "usage.backend",
        ),
    ] {
        let error = sql_settings_with_policy(settings, policy, |name| {
            assert_eq!(
                name, "THINKTHEN_BACKEND",
                "refused SQL settings read a credential"
            );
            named.map(str::to_owned)
        })
        .unwrap_err();
        assert_eq!(error.code().as_str(), code, "{settings} under {policy:?}");
    }
    // An allowed stub the environment names reads that name alone, to its open client.
    let named = |name: &str| {
        assert_eq!(name, "THINKTHEN_BACKEND", "a stub client read a credential");
        Some("stub".to_owned())
    };
    let engine = sql_settings_with_policy("{}", Some("stub:*"), named)
        .unwrap()
        .engine(named)
        .unwrap();
    assert_eq!(engine.resolved_settings().backend(), BackendName::Stub);
    // One the settings name reads nothing at all.
    sql_settings_with_policy(
        r#"{"backend":"stub","model":"ignored"}"#,
        Some("stub:*"),
        |name| panic!("a named stub read {name}"),
    )
    .unwrap()
    .engine(|name| panic!("a named stub read {name}"))
    .unwrap();
}
