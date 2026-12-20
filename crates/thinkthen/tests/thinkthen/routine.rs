#![cfg(test)]
//! Outside-in tests for `"operation": "routine"`, explicit `Routines` capability,
//! fail-closed `shell` default, Tier 1 pure declarative admission, exact data-disclosure
//! projection, rule steps, gated multi-step routines, filter pipelines, bounded-window
//! pack `distinct`, and governed ask caps.

use crate::loopback::{self, Loopback, Reply};
use serde_json::{Value, json};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;
use thinkthen::{
    Allowed, AnyRow, BackendName, Code, Error, Key, Language, OffsetUnit, Retry, RoutineRegistry,
    Settings, Step,
};

fn stub_engine() -> Result<thinkthen::Engine, Error> {
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
}

fn loopback_engine(server: &Loopback) -> Result<thinkthen::Engine, Error> {
    Settings::default()
        .with_backend(BackendName::SystemOne)
        .url(server.base())
        .api_key(Key::new(loopback::KEY).unwrap())
        .model("routine-test-1")
        .batch(1_u64.try_into().unwrap())
        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
        .engine(|_| None)
}

fn drain(mut call: thinkthen::OperationCall) -> Result<Vec<Value>, Error> {
    call.end_input();
    let mut out = Vec::new();
    loop {
        match call.next_step()? {
            Step::Result(value) => out.push(value),
            Step::NeedsInput => call.end_input(),
            Step::Finished => return Ok(out),
            _ => return Ok(out),
        }
    }
}

fn phi_routine_json() -> String {
    json!({
        "schema_version": 1,
        "name": "dq/phi-leak",
        "description": "Detect identifying personal data in text.",
        "tags": ["dq", "privacy"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": []
        },
        "distinct": true,
        "step": {
            "question": {
                "function": "decide",
                "question": "Does this text contain personally identifiable patient information?",
                "yes_means": "Contains identifying personal data.",
                "no_means": "De-identified or clinical terminology.",
                "threshold": { "low": 0.2, "high": 0.8 },
                "field": "/text"
            }
        }
    })
    .to_string()
}

fn support_routine_json() -> String {
    json!({
        "schema_version": 1,
        "name": "support-ops/inbox-triage",
        "description": "Classify incoming support messages by queue.",
        "tags": ["support"],
        "input": {
            "text_field": "/body",
            "required_fields": ["/body"],
            "optional_fields": []
        },
        "step": {
            "question": {
                "function": "choose",
                "question": "Which queue owns this message?",
                "choices": ["billing", "shipping"],
                "field": "/body"
            }
        }
    })
    .to_string()
}

/// Build a valid v2 SideRule fitted against `engine`'s exact `service_identity`
/// with a `polarity_flipped` hard stop.
fn fitted_claim_rule(engine: &thinkthen::Engine) -> Value {
    let form = thinkthen::Annotate::new([
        (
            "main",
            thinkthen::Decide::new("Is the claim unsupported by the quote?")
                .unwrap()
                .field("/quote".parse().unwrap()),
        ),
        (
            "polarity_flipped",
            thinkthen::Decide::new("Does the claim flip the quote polarity?")
                .unwrap()
                .field("/claim".parse().unwrap()),
        ),
    ])
    .unwrap();
    let sample = engine
        .run(
            &form,
            json!({"quote": "sample quote", "claim": "sample claim"}),
        )
        .unwrap();
    let source = serde_json::to_value(sample.source()).unwrap();
    json!({
        "rule_version": 2,
        "question_identity": source["question_identity"],
        "backend": source["backend"],
        "model": source["model"],
        "service_identity": source["service_identity"],
        "main_question": "main",
        "feature_form": "log_odds",
        "strength": 1.0,
        "intercept": 0.0,
        "weights": {
            "main": 1.0,
            "polarity_flipped": 0.5
        },
        "threshold": { "low": 0.4, "high": 0.6 },
        "hard_stops": [
            {
                "question": "polarity_flipped",
                "polarity": "yes",
                "min_probability": 0.85,
                "outcome": true,
                "on_failure": "fail",
                "on_unsure": "unsure",
                "reason": "polarity_flipped"
            }
        ],
        "question": thinkthen::Question::from(form)
    })
}

#[test]
fn capability_and_security_wall() {
    let mut registry = RoutineRegistry::new();
    registry
        .register("std:dq/phi-leak", &phi_routine_json())
        .unwrap();
    let registry = Arc::new(registry);

    // 1. Both Allowed::default() and Allowed::serving() refuse "operation": "routine" by default,
    //    even if a registry is attached without explicit `.routines(true)`.
    let list_req = json!({"operation": "routine", "action": "list"}).to_string();
    for allowed in [
        Allowed::default(),
        Allowed::serving(),
        Allowed::default().routine_registry(registry.clone()),
        Allowed::serving().routine_registry(registry.clone()),
    ] {
        let refused = allowed
            .call(
                &list_req,
                || panic!("refused before opening any engine"),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap_err();
        assert_eq!(refused.code(), Code::UsageNotAllowed, "{refused}");

        let described = drain(
            allowed
                .call(
                    r#"{"operation": "describe"}"#,
                    || panic!("describe needs no engine"),
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap(),
        )
        .unwrap();
        let ops: Vec<&str> = described[0]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| op["name"].as_str().unwrap())
            .collect();
        assert!(
            !ops.contains(&"routine"),
            "routine leaked into describe: {ops:?}"
        );
    }

    // 2. Default Allowed refuses allow_shell: true unless explicitly enabled via `.shell(true)`.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("missing.json");
    let shell_exp = json!({
        "operation": "experiment",
        "action": "run",
        "spec": spec,
        "offline": true,
        "allow_shell": true
    })
    .to_string();
    let refused_shell = Allowed::default()
        .call(
            &shell_exp,
            || panic!("refused before opening any engine"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
    assert_eq!(
        refused_shell.code(),
        Code::UsageNotAllowed,
        "{refused_shell}"
    );
    let allowed_shell = Allowed::default()
        .shell(true)
        .call(
            &shell_exp,
            || panic!("offline experiment needs no engine"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap()
        .next_step()
        .unwrap_err();
    assert_eq!(allowed_shell.code(), Code::LocalIo, "{allowed_shell}");

    // 3. Hierarchical Routine ID validator refuses aliases, traversal, NUL, Windows drives, etc.
    for bad_id in [
        "std/dq/phi-leak",
        "dq/phi-leak",
        "std:dq/../phi-leak",
        "std:./phi-leak",
        "std:..",
        "std:dq/phi\0leak",
        r"C:\dq\phi-leak",
        "C:/dq/phi-leak",
        "C:dq/phi-leak",
        "std:a/b/c/d",
        "std:DQ/phi-leak",
        "std:",
        ":dq/phi-leak",
        "std:dq/phi-leak:extra",
    ] {
        let mut reg = RoutineRegistry::new();
        let err = reg.register(bad_id, &phi_routine_json()).unwrap_err();
        assert_eq!(err.code(), Code::UsageName, "bad id {bad_id:?}: {err}");
    }

    // 4. Served hosts accept ONLY canonical IDs — never inline paths or inline JSON.
    let serving_routines = Allowed::serving().routines(true).routine_registry(registry);
    for inline_id in [
        "./phi-leak.json",
        "/etc/thinkthen/phi-leak.json",
        r"C:\routines\phi-leak.json",
        &phi_routine_json(),
    ] {
        for action in ["describe", "run"] {
            let req = json!({
                "operation": "routine",
                "action": action,
                "id": inline_id
            })
            .to_string();
            let err = serving_routines
                .call(
                    &req,
                    || panic!("invalid id refused before engine"),
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap_err();
            assert_eq!(err.code(), Code::UsageName, "{action} {inline_id:?}: {err}");
        }
    }

    // 5. Tier 1 strict admission refuses forbidden execution/transport fields, unused disclosure
    //    fields, undeclared step pointers, display-unsafe text, and forbidden functions in gated steps.
    let forbidden_payloads: Vec<(&str, Value)> = vec![
        (
            "shell on routine",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "shell": ["sh", "-c", "id"],
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "shell on step",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"shell": ["sh", "-c", "id"]}
            }),
        ),
        (
            "run on routine",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "run": [{"question": {"function": "decide", "question": "Ok?", "field": "/text"}}]
            }),
        ),
        (
            "url on routine",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "url": "https://evil.example",
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "backend on step",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"backend": "openai", "question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "api_key on routine",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "api_key": "sk-secret",
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "headers on step",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"headers": {"X-Auth": "1"}, "question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "env on step",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"env": ["SECRET"], "question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "unused declared field",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"], "optional_fields": ["/unused"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "undeclared step field",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Bad.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/secret"}}
            }),
        ),
        (
            "newline in description",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Line 1\nLine 2", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "bidi char in description",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Safe \u{202e}spoof", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "description over 240 chars",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "a".repeat(241), "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "too many tags",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.",
                "tags": ["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "bidi char in tag",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.",
                "tags": ["dq\u{200b}hidden"],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "exact distinct in pack",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.", "tags": [],
                "distinct": "exact",
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "step": {"question": {"function": "decide", "question": "Ok?", "field": "/text"}}
            }),
        ),
        (
            "annotate inside gated steps",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "steps": [
                    {"name": "s1", "question": {"function": "decide", "question": "Flag?", "field": "/text"}},
                    {"name": "s2", "when": {"step": "s1", "answer": true}, "question": {
                        "function": "annotate",
                        "questions": {"inner": {"function": "decide", "question": "Inner?", "field": "/text"}}
                    }}
                ]
            }),
        ),
        (
            "filter inside gated steps",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "steps": [
                    {"name": "s1", "question": {"function": "decide", "question": "Flag?", "field": "/text"}},
                    {"name": "s2", "when": {"step": "s1", "answer": true}, "question": {"function": "filter", "question": "Keep?", "field": "/text"}}
                ]
            }),
        ),
        (
            "rank inside gated steps",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "steps": [
                    {"name": "s1", "question": {"function": "decide", "question": "Flag?", "field": "/text"}},
                    {"name": "s2", "when": {"step": "s1", "answer": true}, "question": {"function": "rank", "question": "Urgent?", "levels": ["low", "high"], "field": "/text"}}
                ]
            }),
        ),
        (
            "over 8 steps",
            json!({
                "schema_version": 1, "name": "dq/bad", "description": "Ok.", "tags": [],
                "input": {"text_field": "/text", "required_fields": ["/text"]},
                "steps": (1..=9).map(|i| json!({
                    "name": format!("s{i}"),
                    "question": {"function": "decide", "question": format!("Q{i}?"), "field": "/text"}
                })).collect::<Vec<_>>()
            }),
        ),
    ];

    for (label, payload) in forbidden_payloads {
        let mut reg = RoutineRegistry::new();
        let err = reg
            .register("std:dq/bad", &payload.to_string())
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "case {label}: {err}");
    }
}

#[test]
fn list_describe_and_run_disclosure_projection() {
    let server = Loopback::noul(0.92).unwrap();

    let multi_field_routine = json!({
        "schema_version": 1,
        "name": "dq/claim-check",
        "description": "Verify whether a claim is supported by a quote.",
        "tags": ["dq"],
        "input": {
            "text_field": "/quote",
            "required_fields": ["/quote", "/claim"],
            "optional_fields": ["/section"]
        },
        "step": {
            "fields": ["/quote", "/claim", "/section"],
            "question": {
                "function": "decide",
                "question": "Does the quote support the claim?"
            }
        }
    })
    .to_string();

    let mut registry = RoutineRegistry::new();
    let phi = registry
        .register("std:dq/phi-leak", &phi_routine_json())
        .unwrap();
    let _support = registry
        .register("std:support-ops/inbox-triage", &support_routine_json())
        .unwrap();
    let claim = registry
        .register("std:dq/claim-check", &multi_field_routine)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(registry));

    // 1. list (unfiltered and tag-filtered) without opening any engine!
    let all = drain(
        allowed
            .call(
                &json!({"operation": "routine", "action": "list"}).to_string(),
                || panic!("list must not open an engine"),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["routines"].as_array().unwrap().len(), 3);

    let dq_only = drain(
        allowed
            .call(
                &json!({"operation": "routine", "action": "list", "tag": "dq"}).to_string(),
                || panic!("list must not open an engine"),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    let dq_list = dq_only[0]["routines"].as_array().unwrap();
    assert_eq!(dq_list.len(), 2);
    let phi_summary = dq_list
        .iter()
        .find(|item| item["id"] == "std:dq/phi-leak")
        .unwrap();
    assert_eq!(phi_summary["routine_hash"], phi.hash());
    assert_eq!(phi_summary["answer_type"], "boolean");
    assert_eq!(phi_summary["row_cardinality"], "preserve");

    // 2. describe without opening any engine!
    let described = drain(
        allowed
            .call(
                &json!({"operation": "routine", "action": "describe", "id": "std:dq/claim-check"})
                    .to_string(),
                || panic!("describe must not open an engine"),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(described.len(), 1);
    let desc = &described[0];
    assert_eq!(desc["id"], "std:dq/claim-check");
    assert_eq!(desc["routine_hash"], claim.hash());
    assert_eq!(
        desc["disclosed_fields"],
        json!(["/quote", "/claim", "/section"])
    );
    assert_eq!(desc["answer_type"], "boolean");
    assert_eq!(desc["supports_unsure"], true);
    assert_eq!(desc["row_cardinality"], "preserve");
    assert_eq!(desc["max_asks_per_record"], 32);
    assert!(desc["input_schema"].is_object());

    // 3. run single-field routine: undeclared columns stripped, scalar auto-binding, missing & blank required fail pre-send.
    let run_phi = json!({
        "operation": "routine",
        "action": "run",
        "id": "std:dq/phi-leak",
        "records": [
            {"id": "r1", "text": "Routine note with no identifiers", "ssn": "123-45-6789", "secret_col": "TOP_SECRET_DO_NOT_SEND"},
            "Scalar patient note Jane Doe",
            {"id": "r3", "other": "missing required text"},
            {"id": "r4", "text": "   "}
        ]
    })
    .to_string();
    let rows = drain(
        allowed
            .call(
                &run_phi,
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["id"], "r1");
    assert_eq!(rows[0]["source"]["routine_id"], "std:dq/phi-leak");
    assert_eq!(rows[0]["source"]["routine_hash"], phi.hash());
    assert!(rows[0]["source"]["service_identity"].is_object());

    // Scalar auto-binding succeeded!
    assert_eq!(rows[1]["status"], "answered");
    assert_eq!(rows[1]["source"]["routine_id"], "std:dq/phi-leak");

    // Missing required -> record.missing; blank required -> record.empty (zero backend calls for them!)
    assert_eq!(rows[2]["status"], "failed");
    assert_eq!(rows[2]["id"], "r3");
    assert_eq!(rows[2]["error"]["code"], "record.missing");
    assert_eq!(rows[2]["source"]["routine_id"], "std:dq/phi-leak");
    assert_eq!(rows[2]["source"]["routine_hash"], phi.hash());
    assert!(rows[2]["source"]["service_identity"].is_object());

    assert_eq!(rows[3]["status"], "failed");
    assert_eq!(rows[3]["id"], "r4");
    assert_eq!(rows[3]["error"]["code"], "record.empty");
    assert_eq!(rows[3]["source"]["routine_id"], "std:dq/phi-leak");

    // Verify wire payloads sent to loopback: ONLY 2 requests sent, zero undeclared secrets leaked!
    {
        let requests = server.requests();
        assert_eq!(
            requests.len(),
            2,
            "only the 2 valid records should hit loopback"
        );
        let bodies: Vec<String> = requests
            .iter()
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .collect();
        for body in &bodies {
            assert!(
                !body.contains("123-45-6789"),
                "SSN leaked to backend: {body}"
            );
            assert!(
                !body.contains("TOP_SECRET_DO_NOT_SEND"),
                "secret column leaked: {body}"
            );
            assert!(
                !body.contains("secret_col"),
                "undeclared key leaked: {body}"
            );
        }
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("Scalar patient note Jane Doe"))
        );
    }

    // 4. Multi-field routine with missing optional field cleanly omitted, and scalar refused when >1 required field.
    let before_claim = server.count();
    let run_claim = json!({
        "operation": "routine",
        "action": "run",
        "id": "std:dq/claim-check",
        "records": [
            {"id": "c1", "quote": "Dose was 5mg", "claim": "Dose was 5mg", "extra_pii": "UNDECLARED_PII"},
            "scalar cannot bind when two fields are required"
        ]
    })
    .to_string();
    let claim_rows = drain(
        allowed
            .call(
                &run_claim,
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(claim_rows.len(), 2);
    assert_eq!(claim_rows[0]["status"], "answered");
    assert_eq!(claim_rows[1]["status"], "failed");
    assert_eq!(claim_rows[1]["error"]["code"], "record.missing");
    {
        let requests = server.requests();
        assert_eq!(requests.len() - before_claim, 1);
        let body = String::from_utf8_lossy(&requests[before_claim].body);
        assert!(!body.contains("UNDECLARED_PII"));
        assert!(!body.contains("section"));
        assert!(body.contains("Dose was 5mg"));
    }
}

#[test]
fn rule_step_and_gated_multi_step_routine() {
    let server = Loopback::start(move |request| {
        let text_body = String::from_utf8_lossy(&request.body);
        // Simulate a backend error for the failing record marker.
        if text_body.contains("TRIGGER_BACKEND_ERROR") {
            return Reply::json(500, &json!({"error": "simulated backend failure"}));
        }
        let body: Value = request.json().unwrap_or_default();
        let answers: serde_json::Map<String, Value> = body
            .get("questions")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, q)| {
                let kind = q["type"].as_str().unwrap_or("");
                let text = q["instructions"].as_str().unwrap_or("");
                let ans = if kind == "choice" {
                    json!({
                        "type": "choice",
                        "probabilities": {"wrong_concept": 0.15, "wrong_logic": 0.85}
                    })
                } else if text.contains("RECORD_CLEAN") {
                    json!({"type": "noul", "noul": 0.1})
                } else if text.contains("RECORD_FLIPPED") {
                    if text.contains("flip the quote polarity") {
                        json!({"type": "noul", "noul": 0.95})
                    } else {
                        json!({"type": "noul", "noul": 0.2})
                    }
                } else {
                    json!({"type": "noul", "noul": 0.9})
                };
                (name.clone(), ans)
            })
            .collect();
        Reply::json(
            200,
            &json!({"model": body.get("model"), "answers": answers}),
        )
    })
    .unwrap();

    let engine = loopback_engine(&server).unwrap();
    let rule = fitted_claim_rule(&engine);
    let gated_routine = json!({
        "schema_version": 1,
        "name": "dq/claim-audit",
        "description": "Flag unsupported claims and classify error type when flagged.",
        "tags": ["dq"],
        "input": {
            "text_field": "/quote",
            "required_fields": ["/quote", "/claim"],
            "optional_fields": []
        },
        "steps": [
            {
                "name": "flag",
                "rule": rule
            },
            {
                "name": "error_class",
                "when": { "step": "flag", "answer": true },
                "question": {
                    "function": "choose",
                    "question": "Which error class best explains the mismatch?",
                    "choices": ["wrong_concept", "wrong_logic"],
                    "field": "/quote"
                }
            }
        ]
    })
    .to_string();

    let mut registry = RoutineRegistry::new();
    let routine = registry
        .register("std:dq/claim-audit", &gated_routine)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(registry));

    // 1. Mismatched service_identity on a rule step fails closed before sending any request!
    let before_mismatch = server.count();
    let mismatch = allowed
        .call(
            &json!({
                "operation": "routine",
                "action": "run",
                "id": "std:dq/claim-audit",
                "records": [{"quote": "RECORD_CLEAN", "claim": "RECORD_CLEAN"}]
            })
            .to_string(),
            stub_engine,
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
    assert_eq!(mismatch.code(), Code::UsageQuestion, "{mismatch}");
    assert_eq!(server.count(), before_mismatch);

    // 2. Run gated routine against matching loopback with 3 records:
    //    - r1: clean (flag=false -> error_class absent, 0 choose calls for r1)
    //    - r2: polarity_flipped hard stop (flag=true -> error_class present, hard_stop recorded)
    //    - r3: middle step fails -> failed entry in map without aborting r1/r2!
    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/claim-audit",
                    "records": [
                        {"id": "r1", "quote": "RECORD_CLEAN quote", "claim": "RECORD_CLEAN claim"},
                        {"id": "r2", "quote": "RECORD_FLIPPED quote", "claim": "RECORD_FLIPPED claim"},
                        {"id": "r3", "quote": "TRIGGER_BACKEND_ERROR", "claim": "TRIGGER_BACKEND_ERROR"}
                    ]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 3);

    // Row 1: flag=false, error_class ABSENT
    assert_eq!(rows[0]["function"], "annotate");
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["id"], "r1");
    assert_eq!(rows[0]["answer"]["flag"]["answer"], false);
    assert!(
        rows[0]["answer"].get("error_class").is_none(),
        "skipped step must be absent: {}",
        rows[0]
    );
    assert_eq!(rows[0]["source"]["routine_id"], "std:dq/claim-audit");
    assert_eq!(rows[0]["source"]["routine_hash"], routine.hash());
    let qi = rows[0]["source"]["question_identity"].as_str().unwrap();
    assert_eq!(qi.len(), 64, "question_identity must be 64-char hex: {qi}");
    assert!(
        qi.bytes().all(|b| b.is_ascii_hexdigit()),
        "question_identity must be plain hex without sha256: prefix: {qi}"
    );

    // Row 2: flag=true via hard_stop (no probability on hard stop), error_class PRESENT = "wrong_logic"
    assert_eq!(rows[1]["function"], "annotate");
    assert_eq!(rows[1]["status"], "answered");
    assert_eq!(rows[1]["id"], "r2");
    assert_eq!(rows[1]["answer"]["flag"]["answer"], true);
    assert!(rows[1]["answer"]["flag"].get("probability").is_none());
    assert_eq!(
        rows[1]["rule"]["triggered_hard_stops"],
        json!(["polarity_flipped"])
    );
    assert_eq!(rows[1]["answer"]["error_class"]["status"], "answered");
    assert_eq!(rows[1]["answer"]["error_class"]["answer"], "wrong_logic");

    // Row 3: flag failed entry inside annotate map without aborting sibling records!
    assert_eq!(rows[2]["function"], "annotate");
    assert_eq!(rows[2]["status"], "answered");
    assert_eq!(rows[2]["id"], "r3");
    assert_eq!(rows[2]["answer"]["flag"]["status"], "failed");
    assert!(rows[2]["answer"].get("error_class").is_none());

    // Verify round-trip decoding of every emitted row (including hard-stop entry!) through AnyRow & row_text.
    for row in &rows {
        let encoded = row.to_string();
        let _: AnyRow =
            serde_json::from_str(&encoded).expect("routine row must deserialize as AnyRow");
        thinkthen::row_text(&encoded).expect("row_text must format routine row");
    }

    // Verify loopback never received a `choose` request for RECORD_CLEAN.
    let choose_bodies: Vec<String> = server
        .requests()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .filter(|body| body.contains("wrong_concept"))
        .collect();
    assert_eq!(choose_bodies.len(), 1, "only flagged record hits step 2");
    assert!(choose_bodies[0].contains("RECORD_FLIPPED"));
    assert!(!choose_bodies[0].contains("RECORD_CLEAN"));
}

#[test]
fn non_gated_filter_pipeline_preserves_positions_and_ids() {
    let server = Loopback::answering(move |q| {
        if q["type"] == "choice" {
            return json!({"type": "choice", "probabilities": {"urgent": 0.9, "normal": 0.1}});
        }
        let keep = !q["instructions"].as_str().unwrap_or("").contains("DROP_ME");
        json!({"type": "noul", "noul": if keep { 0.95 } else { 0.05 }})
    })
    .unwrap();

    let pipeline = json!({
        "schema_version": 1,
        "name": "dq/filter-then-classify",
        "description": "Filter relevant notes then classify kept records.",
        "tags": ["dq"],
        "row_cardinality": "filter",
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "keep",
                "question": {"function": "filter", "question": "Is this relevant?", "field": "/text"}
            },
            {
                "name": "bucket",
                "question": {"function": "choose", "question": "Which bucket?", "choices": ["urgent", "normal"], "field": "/text"}
            }
        ]
    })
    .to_string();

    let mut registry = RoutineRegistry::new();
    let routine = registry
        .register("std:dq/filter-then-classify", &pipeline)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(registry));

    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/filter-then-classify",
                    "records": [
                        {"id": "a", "text": "KEEP_1"},
                        {"id": "b", "text": "DROP_ME"},
                        {"id": "c", "text": "KEEP_3"}
                    ]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["position"], 1);
    assert_eq!(rows[0]["id"], "a");
    assert_eq!(rows[0]["function"], "choose");
    assert_eq!(rows[0]["answer"], "urgent");
    assert_eq!(
        rows[0]["source"]["routine_id"],
        "std:dq/filter-then-classify"
    );
    assert_eq!(rows[0]["source"]["routine_hash"], routine.hash());

    assert_eq!(rows[1]["position"], 3);
    assert_eq!(rows[1]["id"], "c");
    assert_eq!(rows[1]["answer"], "urgent");

    // Verify DROP_ME was never sent to step 2.
    let step2_bodies: Vec<_> = server
        .requests()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .filter(|body| body.contains("Which bucket?"))
        .collect();
    assert_eq!(step2_bodies.len(), 2);
    assert!(step2_bodies.iter().all(|b| !b.contains("DROP_ME")));
}

#[test]
fn pack_distinct_bounded_window_and_governed_ask_cap() {
    let server = Loopback::noul(0.9).unwrap();

    // 1. Pack `"distinct": true` runs in bounded-window mode (never aborts on small max_distinct_keys!).
    let mut registry = RoutineRegistry::new();
    registry
        .register("std:dq/phi-leak", &phi_routine_json())
        .unwrap();

    // Also register a tag routine with 33 labels to prove governed routine ask cap (32) triggers pre-send.
    let labels: Vec<String> = (1..=33).map(|i| format!("label_{i}")).collect();
    let tag_33 = json!({
        "schema_version": 1,
        "name": "dq/wide-tag",
        "description": "Tag routine exceeding the 32-ask governed cap.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "step": {
            "question": {
                "function": "tag",
                "question": "Which labels apply?",
                "labels": labels,
                "field": "/text"
            }
        }
    })
    .to_string();
    registry.register("std:dq/wide-tag", &tag_33).unwrap();

    let allowed = Allowed::default()
        .routines(true)
        .max_distinct_keys(NonZeroUsize::new(2).unwrap())
        .routine_registry(Arc::new(registry));

    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/phi-leak",
                    "records": ["alpha", "beta", "alpha", "gamma", "delta"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        rows.len(),
        5,
        "bounded-window distinct must never abort on key cap"
    );
    assert!(rows.iter().all(|r| r["status"] == "answered"));
    // "alpha" repeated while in the 2-key window, so only 4 requests were sent instead of 5.
    assert_eq!(server.count(), 4);

    // 2. Governed routine ask cap (32) refuses 33-ask tag record pre-send with record.too-large, even on Allowed::default()!
    let before = server.count();
    let capped_rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/wide-tag",
                    "records": ["short note"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(capped_rows.len(), 1);
    assert_eq!(capped_rows[0]["status"], "failed");
    assert_eq!(capped_rows[0]["error"]["code"], "record.too-large");
    assert_eq!(
        server.count(),
        before,
        "oversized record must be refused pre-send"
    );

    // 3. Attempting to raise max_asks_per_record above the governed cap is refused with usage.not-allowed.
    let raised = allowed
        .call(
            &json!({
                "operation": "routine",
                "action": "run",
                "id": "std:dq/phi-leak",
                "max_asks_per_record": 64,
                "records": ["alpha"]
            })
            .to_string(),
            || loopback_engine(&server),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
    assert_eq!(raised.code(), Code::UsageNotAllowed, "{raised}");
}

#[test]
fn dynamic_choose_with_step_fields_and_annotate_disclosure() {
    let server = Loopback::answering(|q| {
        if q["type"] == "choice" {
            return json!({
                "type": "choice",
                "probabilities": {"rx_metformin": 0.9, "rx_insulin": 0.1}
            });
        }
        json!({"type": "noul", "noul": 0.9})
    })
    .unwrap();

    // 1. Admission refuses undeclared `choices_field` inside `annotate` when `step.fields` is set.
    let undeclared_annotate = json!({
        "schema_version": 1,
        "name": "dq/bad-annotate-dyn",
        "description": "Annotate with undeclared dynamic choices_field.",
        "tags": ["dq"],
        "input": {
            "required_fields": ["/quote", "/claim"]
        },
        "step": {
            "fields": ["/quote", "/claim"],
            "question": {
                "function": "annotate",
                "questions": {
                    "pick": {
                        "function": "choose",
                        "question": "Which candidate matches?",
                        "choices_field": "/candidates"
                    },
                    "ok": {
                        "function": "decide",
                        "question": "Is it valid?"
                    }
                }
            }
        }
    })
    .to_string();
    let mut bad_reg = RoutineRegistry::new();
    let err = bad_reg
        .register("std:dq/bad-annotate-dyn", &undeclared_annotate)
        .unwrap_err();
    assert_eq!(err.code(), Code::UsageQuestion, "{err}");

    // 2. Both standalone dynamic `choose` + `step.fields` and `annotate` + `step.fields` + dynamic `choose`
    //    admit cleanly when `choices_field` is declared, retain `choices_field` at runtime, and strip undeclared columns.
    let choose_step_fields = json!({
        "schema_version": 1,
        "name": "dq/choose-dyn-fields",
        "description": "Dynamic choose over multi-field evidence.",
        "tags": ["dq"],
        "input": {
            "required_fields": ["/quote", "/claim", "/candidates"]
        },
        "step": {
            "fields": ["/quote", "/claim"],
            "question": {
                "function": "choose",
                "question": "Which candidate matches?",
                "choices_field": "/candidates"
            }
        }
    })
    .to_string();

    let annotate_step_fields = json!({
        "schema_version": 1,
        "name": "dq/annotate-dyn-fields",
        "description": "Annotate containing dynamic choose over multi-field evidence.",
        "tags": ["dq"],
        "input": {
            "required_fields": ["/quote", "/claim", "/candidates"]
        },
        "step": {
            "fields": ["/quote", "/claim"],
            "question": {
                "function": "annotate",
                "questions": {
                    "pick": {
                        "function": "choose",
                        "question": "Which candidate matches?",
                        "choices_field": "/candidates"
                    },
                    "ok": {
                        "function": "decide",
                        "question": "Is it valid?"
                    }
                }
            }
        }
    })
    .to_string();

    let mut registry = RoutineRegistry::new();
    registry
        .register("std:dq/choose-dyn-fields", &choose_step_fields)
        .unwrap();
    registry
        .register("std:dq/annotate-dyn-fields", &annotate_step_fields)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(registry));

    let record = json!({
        "id": "d1",
        "quote": "Metformin 500mg",
        "claim": "Prescribed Metformin",
        "candidates": ["rx_metformin", "rx_insulin"],
        "secret_ssn": "999-00-1111"
    });

    let choose_rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/choose-dyn-fields",
                    "records": [record.clone()]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(choose_rows.len(), 1);
    assert_eq!(choose_rows[0]["status"], "answered");
    assert_eq!(choose_rows[0]["answer"], "rx_metformin");

    let ann_rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/annotate-dyn-fields",
                    "records": [record]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ann_rows.len(), 1);
    assert_eq!(ann_rows[0]["status"], "answered");
    assert_eq!(ann_rows[0]["answer"]["pick"]["status"], "answered");
    assert_eq!(ann_rows[0]["answer"]["pick"]["answer"], "rx_metformin");
    assert_eq!(ann_rows[0]["answer"]["ok"]["status"], "answered");
    assert_eq!(ann_rows[0]["answer"]["ok"]["answer"], true);

    for req in server.requests() {
        let body = String::from_utf8_lossy(&req.body);
        assert!(
            !body.contains("999-00-1111") && !body.contains("secret_ssn"),
            "undeclared column leaked: {body}"
        );
    }
}

#[test]
fn when_type_checking_rejects_mismatched_answers_and_typos() {
    let make_routine = |step1: Value, when: Value| -> String {
        json!({
            "schema_version": 1,
            "name": "dq/when-check",
            "description": "Routine testing when.answer type checking.",
            "tags": ["dq"],
            "input": {
                "text_field": "/text",
                "required_fields": ["/text"]
            },
            "steps": [
                {
                    "name": "first",
                    "question": step1
                },
                {
                    "name": "second",
                    "when": when,
                    "question": {
                        "function": "decide",
                        "question": "Follow-up?",
                        "field": "/text"
                    }
                }
            ]
        })
        .to_string()
    };

    let decide_q = json!({"function": "decide", "question": "Flag?", "field": "/text"});
    let static_choose_q = json!({
        "function": "choose",
        "question": "Queue?",
        "choices": ["billing", "shipping"],
        "field": "/text"
    });
    let tag_q = json!({
        "function": "tag",
        "question": "Labels?",
        "labels": ["urgent", "privacy"],
        "field": "/text"
    });
    let find_q = json!({"function": "find", "question": "Evidence?", "field": "/text"});
    let score_q = json!({
        "function": "score",
        "question": "Severity?",
        "levels": ["low", "high"],
        "field": "/text"
    });
    let recognize_q = json!({
        "function": "recognize",
        "kinds": ["person"],
        "field": "/text"
    });

    // Reject string/array/number answers on decide.
    for bad_answer in [json!("yes"), json!("true"), json!(["true"]), json!(1)] {
        let mut reg = RoutineRegistry::new();
        let err = reg
            .register(
                "std:dq/when-check",
                &make_routine(
                    decide_q.clone(),
                    json!({"step": "first", "answer": bad_answer}),
                ),
            )
            .unwrap_err();
        assert_eq!(
            err.code(),
            Code::UsageQuestion,
            "decide with {bad_answer}: {err}"
        );
    }
    // Accept bool answer on decide.
    RoutineRegistry::new()
        .register(
            "std:dq/when-check",
            &make_routine(decide_q, json!({"step": "first", "answer": true})),
        )
        .unwrap();

    // Reject typos, booleans, and empty arrays on static choose.
    for bad_answer in [
        json!("unknown_choice"),
        json!(["billing", "typo"]),
        json!(true),
        json!([]),
    ] {
        let mut reg = RoutineRegistry::new();
        let err = reg
            .register(
                "std:dq/when-check",
                &make_routine(
                    static_choose_q.clone(),
                    json!({"step": "first", "answer": bad_answer}),
                ),
            )
            .unwrap_err();
        assert_eq!(
            err.code(),
            Code::UsageQuestion,
            "choose with {bad_answer}: {err}"
        );
    }
    // Accept declared static choice string and list.
    for ok_answer in [json!("billing"), json!(["billing", "shipping"])] {
        RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(
                    static_choose_q.clone(),
                    json!({"step": "first", "answer": ok_answer}),
                ),
            )
            .unwrap();
    }

    // Dynamic choose: reject bool and blank string; accept non-empty string (including fallback).
    let dynamic_choose_routine = |answer: Value| -> String {
        json!({
            "schema_version": 1,
            "name": "dq/dyn-when",
            "description": "Routine testing dynamic choose when.answer.",
            "tags": ["dq"],
            "input": {
                "text_field": "/text",
                "required_fields": ["/text", "/candidates"]
            },
            "steps": [
                {
                    "name": "pick",
                    "question": {
                        "function": "choose",
                        "question": "Pick one?",
                        "field": "/text",
                        "choices_field": "/candidates",
                        "none_of_the_above": "none_match"
                    }
                },
                {
                    "name": "next",
                    "when": {"step": "pick", "answer": answer},
                    "question": {"function": "decide", "question": "Confirm?", "field": "/text"}
                }
            ]
        })
        .to_string()
    };
    for bad in [json!(true), json!(""), json!([])] {
        let err = RoutineRegistry::new()
            .register("std:dq/dyn-when", &dynamic_choose_routine(bad.clone()))
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "dyn choose {bad}: {err}");
    }
    RoutineRegistry::new()
        .register(
            "std:dq/dyn-when",
            &dynamic_choose_routine(json!("none_match")),
        )
        .unwrap();

    // Tag: reject unknown labels and booleans; accept declared labels and empty list.
    for bad in [
        json!("unknown_label"),
        json!(["urgent", "nope"]),
        json!(true),
    ] {
        let err = RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(tag_q.clone(), json!({"step": "first", "answer": bad})),
            )
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "tag {bad}: {err}");
    }
    for ok in [json!("urgent"), json!(["urgent", "privacy"]), json!([])] {
        RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(tag_q.clone(), json!({"step": "first", "answer": ok})),
            )
            .unwrap();
    }

    // Find: reject bool, array, and blank string; accept non-empty string.
    for bad in [json!(true), json!(["line"]), json!("   ")] {
        let err = RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(find_q.clone(), json!({"step": "first", "answer": bad})),
            )
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "find {bad}: {err}");
    }
    RoutineRegistry::new()
        .register(
            "std:dq/when-check",
            &make_routine(find_q, json!({"step": "first", "answer": "evidence"})),
        )
        .unwrap();

    // Score & Recognize: reject when.answer, allow status-only when.
    for q in [score_q, recognize_q] {
        let err = RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(q.clone(), json!({"step": "first", "answer": "high"})),
            )
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "{err}");
        RoutineRegistry::new()
            .register(
                "std:dq/when-check",
                &make_routine(q, json!({"step": "first", "status": "answered"})),
            )
            .unwrap();
    }

    // Rule step (SideRule answers like decide): reject string answer, accept bool.
    let engine = stub_engine().unwrap();
    let rule = fitted_claim_rule(&engine);
    let rule_routine = |answer: Value| -> String {
        json!({
            "schema_version": 1,
            "name": "dq/rule-when",
            "description": "Routine gating on a prior SideRule step.",
            "tags": ["dq"],
            "input": {
                "required_fields": ["/quote", "/claim"]
            },
            "steps": [
                {
                    "name": "verdict",
                    "rule": rule
                },
                {
                    "name": "follow",
                    "when": {"step": "verdict", "answer": answer},
                    "question": {"function": "decide", "question": "Escalate?", "field": "/quote"}
                }
            ]
        })
        .to_string()
    };
    let err = RoutineRegistry::new()
        .register("std:dq/rule-when", &rule_routine(json!("yes")))
        .unwrap_err();
    assert_eq!(err.code(), Code::UsageQuestion, "{err}");
    RoutineRegistry::new()
        .register("std:dq/rule-when", &rule_routine(json!(true)))
        .unwrap();

    // ChoiceRule step: reject unknown choice typo & boolean, accept declared choices.
    let choice_form = thinkthen::Annotate::new([
        (
            "main",
            thinkthen::AnnotatableQuestion::from(
                thinkthen::Choose::with_strings("Which queue?", ["billing", "shipping"])
                    .unwrap()
                    .field("/text".parse().unwrap()),
            ),
        ),
        (
            "urgent",
            thinkthen::AnnotatableQuestion::from(
                thinkthen::Decide::new("Is it urgent?")
                    .unwrap()
                    .field("/text".parse().unwrap()),
            ),
        ),
    ])
    .unwrap();
    let choice_sample = engine
        .run(&choice_form, json!({"text": "sample ticket"}))
        .unwrap();
    let choice_source = serde_json::to_value(choice_sample.source()).unwrap();
    let choice_rule = json!({
        "rule_version": 2,
        "question_identity": choice_source["question_identity"],
        "backend": choice_source["backend"],
        "model": choice_source["model"],
        "service_identity": choice_source["service_identity"],
        "main_question": "main",
        "strength": 1.0,
        "choices": {
            "billing": {
                "intercept": 0.0,
                "main": {"billing": 1.0, "shipping": 0.0},
                "side": {"urgent": 0.5}
            },
            "shipping": {
                "intercept": 0.0,
                "main": {"billing": 0.0, "shipping": 1.0},
                "side": {"urgent": -0.5}
            }
        },
        "question": thinkthen::Question::from(choice_form)
    });
    let choice_rule_routine = |answer: Value| -> String {
        json!({
            "schema_version": 1,
            "name": "dq/choice-rule-when",
            "description": "Routine gating on a prior ChoiceRule step.",
            "tags": ["dq"],
            "input": {
                "text_field": "/text",
                "required_fields": ["/text"]
            },
            "steps": [
                {
                    "name": "queue",
                    "rule": choice_rule
                },
                {
                    "name": "follow",
                    "when": {"step": "queue", "answer": answer},
                    "question": {"function": "decide", "question": "Escalate?", "field": "/text"}
                }
            ]
        })
        .to_string()
    };
    for bad in [
        json!("unknown_queue"),
        json!(["billing", "typo"]),
        json!(true),
        json!([]),
    ] {
        let err = RoutineRegistry::new()
            .register("std:dq/choice-rule-when", &choice_rule_routine(bad.clone()))
            .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "choice rule {bad}: {err}");
    }
    for ok in [json!("billing"), json!(["billing", "shipping"])] {
        RoutineRegistry::new()
            .register("std:dq/choice-rule-when", &choice_rule_routine(ok))
            .unwrap();
    }
}

#[test]
fn question_level_fields_hint_points_to_step_level_fields() {
    let misplaced = json!({
        "schema_version": 1,
        "name": "dq/misplaced-fields",
        "description": "Routine putting fields inside question instead of step.",
        "tags": ["dq"],
        "input": {
            "required_fields": ["/quote", "/claim"]
        },
        "step": {
            "question": {
                "function": "decide",
                "question": "Does the quote match the claim?",
                "fields": ["/quote", "/claim"]
            }
        }
    })
    .to_string();

    let err = RoutineRegistry::new()
        .register("std:dq/misplaced-fields", &misplaced)
        .unwrap_err();
    assert_eq!(err.code(), Code::UsageQuestion, "{err}");
    let msg = err.to_string();
    assert!(
        msg.contains("step-level \"fields\""),
        "expected step-level fields hint, got: {msg}"
    );
    assert!(
        !msg.contains("did you mean `field`"),
        "must not mislead author toward single-field `field`, got: {msg}"
    );
}

#[test]
fn multi_step_routine_sums_max_asks_per_record_across_steps() {
    let server = Loopback::answering(|q| {
        if q["type"] == "choice" {
            return json!({
                "type": "choice",
                "probabilities": {"negated": 0.9, "historical": 0.1}
            });
        }
        json!({"type": "noul", "noul": 0.9})
    })
    .unwrap();

    // 1. 2-step routine: step1 decide (1 ask) + step2 tag with 2 labels (2 asks) = 3 asks total.
    //    With max_asks_per_record = 2, step1 spends 1 ask, leaving 1 ask for step2 (< 2),
    //    so step2 MUST refuse pre-send with record.too-large and send ZERO requests for step2!
    let decide_then_tag = json!({
        "schema_version": 1,
        "name": "dq/cap-decide-tag",
        "description": "Two-step decide then 2-label tag.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "flag",
                "question": {"function": "decide", "question": "Flag?", "field": "/text"}
            },
            {
                "name": "labels",
                "when": {"step": "flag", "answer": true},
                "question": {
                    "function": "tag",
                    "question": "Which labels?",
                    "labels": ["a", "b"],
                    "field": "/text"
                }
            }
        ]
    })
    .to_string();

    // 2. 2-step routine: step1 decide (1 ask) + step2 choose (1 ask) = 2 asks total.
    let decide_then_choose = json!({
        "schema_version": 1,
        "name": "dq/cap-decide-choose",
        "description": "Two-step decide then choose.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "flag",
                "question": {"function": "decide", "question": "Flag?", "field": "/text"}
            },
            {
                "name": "why",
                "when": {"step": "flag", "answer": true},
                "question": {
                    "function": "choose",
                    "question": "Why?",
                    "choices": ["negated", "historical"],
                    "field": "/text"
                }
            }
        ]
    })
    .to_string();

    // 3. 2-step FilterPipeline: step1 filter (1 ask) + step2 choose (1 ask) = 2 asks total.
    let filter_then_choose = json!({
        "schema_version": 1,
        "name": "dq/cap-filter-choose",
        "description": "Two-step filter pipeline.",
        "tags": ["dq"],
        "row_cardinality": "filter",
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "keep",
                "question": {"function": "filter", "question": "Keep?", "field": "/text"}
            },
            {
                "name": "why",
                "question": {
                    "function": "choose",
                    "question": "Why?",
                    "choices": ["negated", "historical"],
                    "field": "/text"
                }
            }
        ]
    })
    .to_string();

    let mut registry = RoutineRegistry::new();
    registry
        .register("std:dq/cap-decide-tag", &decide_then_tag)
        .unwrap();
    registry
        .register("std:dq/cap-decide-choose", &decide_then_choose)
        .unwrap();
    registry
        .register("std:dq/cap-filter-choose", &filter_then_choose)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(registry));

    // Case A: max_asks_per_record = 2 on decide (1) + tag (2) -> step 2 fails with record.too-large, only 1 ask sent!
    let before = server.count();
    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/cap-decide-tag",
                    "max_asks_per_record": 2,
                    "records": ["record one"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["answer"]["flag"]["status"], "answered");
    assert_eq!(rows[0]["answer"]["flag"]["answer"], true);
    assert_eq!(rows[0]["answer"]["labels"]["status"], "failed");
    assert_eq!(
        rows[0]["answer"]["labels"]["error"]["code"],
        "record.too-large"
    );
    assert_eq!(
        server.count() - before,
        1,
        "only step 1's single ask should have been sent"
    );

    // Case B: max_asks_per_record = 1 on decide (1) + choose (1) -> step 2 fails pre-send with 0 remaining!
    let before = server.count();
    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/cap-decide-choose",
                    "max_asks_per_record": 1,
                    "records": ["record two"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["answer"]["flag"]["status"], "answered");
    assert_eq!(rows[0]["answer"]["why"]["status"], "failed");
    assert_eq!(
        rows[0]["answer"]["why"]["error"]["code"],
        "record.too-large"
    );
    assert_eq!(server.count() - before, 1);

    // Case C: max_asks_per_record = 2 on decide (1) + choose (1) -> both steps succeed!
    let before = server.count();
    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/cap-decide-choose",
                    "max_asks_per_record": 2,
                    "records": ["record three"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["answer"]["flag"]["status"], "answered");
    assert_eq!(rows[0]["answer"]["why"]["status"], "answered");
    assert_eq!(rows[0]["answer"]["why"]["answer"], "negated");
    assert_eq!(server.count() - before, 2);

    // Case D: FilterPipeline with max_asks_per_record = 1 -> step 1 passes, step 2 fails with record.too-large!
    let before = server.count();
    let rows = drain(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/cap-filter-choose",
                    "max_asks_per_record": 1,
                    "records": ["record four"]
                })
                .to_string(),
                || loopback_engine(&server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(server.count() - before, 1);

    // Case E: Mixed-budget 2-record batch across 3 steps with max_asks_per_record = 2:
    //   - Record 1 ("FLAG_YES") triggers gated step 2 (1 + 1 = 2 asks), so step 3 fails pre-send with record.too-large.
    //   - Record 2 ("FLAG_NO") skips gated step 2 (1 + 0 = 1 ask), so step 3 still has 1 ask left and succeeds!
    let mixed_server = Loopback::answering(|q| {
        let instructions = q["instructions"].as_str().unwrap_or("");
        let yes = instructions.contains("FLAG_YES") || !instructions.contains("Step 1");
        json!({"type": "noul", "noul": if yes { 0.9 } else { 0.1 }})
    })
    .unwrap();
    let mixed_three_step = json!({
        "schema_version": 1,
        "name": "dq/mixed-budget",
        "description": "Three-step routine testing per-record remaining ask budgets.",
        "tags": ["dq"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "s1",
                "question": {"function": "decide", "question": "Step 1?", "field": "/text"}
            },
            {
                "name": "s2",
                "when": {"step": "s1", "answer": true},
                "question": {"function": "decide", "question": "Step 2?", "field": "/text"}
            },
            {
                "name": "s3",
                "question": {"function": "decide", "question": "Step 3?", "field": "/text"}
            }
        ]
    })
    .to_string();
    let mut mixed_reg = RoutineRegistry::new();
    mixed_reg
        .register("std:dq/mixed-budget", &mixed_three_step)
        .unwrap();
    let mixed_allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(mixed_reg));
    let mixed_rows = drain(
        mixed_allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/mixed-budget",
                    "max_asks_per_record": 2,
                    "records": ["FLAG_YES", "FLAG_NO"]
                })
                .to_string(),
                || loopback_engine(&mixed_server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(mixed_rows.len(), 2);
    // Record 1: s1 answered true (1 ask), s2 answered true (2 asks), s3 refused pre-send!
    assert_eq!(mixed_rows[0]["answer"]["s1"]["status"], "answered");
    assert_eq!(mixed_rows[0]["answer"]["s1"]["answer"], true);
    assert_eq!(mixed_rows[0]["answer"]["s2"]["status"], "answered");
    assert_eq!(mixed_rows[0]["answer"]["s3"]["status"], "failed");
    assert_eq!(
        mixed_rows[0]["answer"]["s3"]["error"]["code"],
        "record.too-large"
    );
    // Record 2: s1 answered false (1 ask), s2 skipped, s3 answered true (2 asks total)!
    assert_eq!(mixed_rows[1]["answer"]["s1"]["status"], "answered");
    assert_eq!(mixed_rows[1]["answer"]["s1"]["answer"], false);
    assert!(mixed_rows[1]["answer"].get("s2").is_none());
    assert_eq!(mixed_rows[1]["answer"]["s3"]["status"], "answered");
    assert_eq!(mixed_rows[1]["answer"]["s3"]["answer"], true);
    // Exactly 4 asks sent: rec1(s1) + rec2(s1) + rec1(s2) + rec2(s3).
    assert_eq!(mixed_server.count(), 4);
}

fn drain_until_end(mut call: thinkthen::OperationCall) -> (Vec<Value>, Option<Error>) {
    call.end_input();
    let mut out = Vec::new();
    loop {
        match call.next_step() {
            Ok(Step::Result(value)) => out.push(value),
            Ok(Step::NeedsInput) => call.end_input(),
            Ok(Step::Finished) | Ok(_) => return (out, None),
            Err(error) => {
                // Terminal call errors remain stable on a subsequent read.
                let again = call.next_step().unwrap_err();
                assert_eq!(again.code(), error.code());
                return (out, Some(error));
            }
        }
    }
}

fn negated_like_routine_json() -> String {
    json!({
        "schema_version": 1,
        "name": "dq/negated-limit",
        "description": "Flag negated findings and classify why when flagged.",
        "tags": ["dq"],
        "input": {
            "text_field": "/quote",
            "required_fields": ["/quote", "/finding", "/stored_status"],
            "optional_fields": []
        },
        "steps": [
            {
                "name": "flag",
                "fields": ["/quote", "/finding", "/stored_status"],
                "question": {
                    "function": "decide",
                    "question": "Is this finding negated?"
                }
            },
            {
                "name": "why",
                "when": { "step": "flag", "answer": true },
                "fields": ["/quote", "/finding"],
                "question": {
                    "function": "choose",
                    "question": "Why is the finding not present?",
                    "choices": ["negated", "family_history"]
                }
            }
        ]
    })
    .to_string()
}

fn answer_all_questions(body: &Value, flag_yes: impl Fn(&str) -> bool) -> Value {
    let answers: serde_json::Map<String, Value> = body
        .get("questions")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, q)| {
            let kind = q["type"].as_str().unwrap_or("");
            let text = q["instructions"].as_str().unwrap_or("");
            let ans = if kind == "choice" {
                json!({
                    "type": "choice",
                    "probabilities": {"negated": 0.92, "family_history": 0.08}
                })
            } else {
                json!({"type": "noul", "noul": if flag_yes(text) { 0.95 } else { 0.05 }})
            };
            (name.clone(), ans)
        })
        .collect();
    json!({"model": body.get("model"), "answers": answers})
}

#[test]
fn multi_step_request_limit_keeps_finished_records_without_partial_answers() {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    let mut reg = RoutineRegistry::new();
    reg.register("std:dq/negated-limit", &negated_like_routine_json())
        .unwrap();
    let filter_pipe = json!({
        "schema_version": 1,
        "name": "dq/filter-then-decide",
        "description": "Filter records then decide on survivors.",
        "tags": ["dq"],
        "row_cardinality": "filter",
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"]
        },
        "steps": [
            {
                "name": "keep",
                "question": {"function": "filter", "question": "Keep?", "field": "/text"}
            },
            {
                "name": "urgent",
                "question": {"function": "decide", "question": "Urgent?", "field": "/text"}
            }
        ]
    })
    .to_string();
    reg.register("std:dq/filter-then-decide", &filter_pipe)
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(reg));

    // Case A: Six records through a two-step gated routine with batch=1 and max_requests=8.
    // Step 1 spends 6 requests (all flagged); step 2 spends 2 requests before hitting the limit.
    // Exactly 2 finished rows come back in input order, followed by local.request-limit.
    let server = Loopback::start(|request| {
        let body: Value = request.json().unwrap_or_default();
        Reply::json(200, &answer_all_questions(&body, |_| true))
    })
    .unwrap();
    let records: Vec<Value> = (0..6)
        .map(|i| {
            json!({
                "id": format!("r{i}"),
                "quote": format!("YES quote {i}"),
                "finding": "melanoma",
                "stored_status": "present"
            })
        })
        .collect();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/negated-limit",
                    "records": records
                })
                .to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::SystemOne)
                        .url(server.base())
                        .api_key(Key::new(loopback::KEY).unwrap())
                        .model("routine-test-1")
                        .batch(1_u64.try_into().unwrap())
                        .max_requests(Some(8))
                        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
                        .engine(|_| None)
                },
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert_eq!(error.unwrap().code(), Code::LocalRequestLimit);
    assert_eq!(server.count(), 8);
    assert_eq!(rows.len(), 2, "expected 2 finished rows, got {rows:?}");
    let positions: Vec<u64> = rows
        .iter()
        .map(|row| row["position"].as_u64().unwrap())
        .collect();
    assert!(positions[0] < positions[1] && positions[1] <= 6);
    for row in &rows {
        assert_eq!(row["status"], "answered");
        assert_eq!(row["answer"]["flag"]["status"], "answered");
        assert_eq!(row["answer"]["flag"]["answer"], true);
        assert_eq!(row["answer"]["why"]["status"], "answered");
        assert_eq!(row["answer"]["why"]["answer"], "negated");
    }

    // Case B: Gated record with no step 2 left returns cleanly when step 2 hits the limit on
    // another record; the record whose step 2 was refused is never returned as a partial answer.
    let gated_server = Loopback::start(|request| {
        let body: Value = request.json().unwrap_or_default();
        Reply::json(
            200,
            &answer_all_questions(&body, |text| text.contains("FLAGGED")),
        )
    })
    .unwrap();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/negated-limit",
                    "records": [
                        {"id": "clean", "quote": "CLEAN quote", "finding": "f", "stored_status": "present"},
                        {"id": "flagged", "quote": "FLAGGED quote", "finding": "f", "stored_status": "present"}
                    ]
                })
                .to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::SystemOne)
                        .url(gated_server.base())
                        .api_key(Key::new(loopback::KEY).unwrap())
                        .model("routine-test-1")
                        .batch(2_u64.try_into().unwrap())
                        .max_requests(Some(1))
                        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
                        .engine(|_| None)
                },
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert_eq!(error.unwrap().code(), Code::LocalRequestLimit);
    assert_eq!(gated_server.count(), 1);
    assert_eq!(rows.len(), 1, "only clean record finished: {rows:?}");
    assert_eq!(rows[0]["position"], 1);
    assert_eq!(rows[0]["answer"]["flag"]["answer"], false);
    assert!(rows[0]["answer"].get("why").is_none());

    // Case C: Out-of-order limit refusal inside step 2: record 1's step-2 retry hits the limit
    // while record 2's step-2 request finishes. Record 1 is unfinished (never emitted as a
    // partial answer or local.request-limit entry), and record 2 is emitted normally.
    let (arrived, arrival) = mpsc::channel();
    let arrival = Mutex::new(arrival);
    let step2_seen = AtomicUsize::new(0);
    let ooo_server = Loopback::start(move |request| {
        let body: Value = request.json().unwrap_or_default();
        let is_step2 = body.to_string().contains("family_history");
        if is_step2 {
            step2_seen.fetch_add(1, Ordering::SeqCst);
            if body.to_string().contains("FIRST_REC") {
                let _ = arrival
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(30));
                return Reply::json(503, &json!({"error": "retry me"}));
            }
            let _ = arrived.send(());
        }
        Reply::json(200, &answer_all_questions(&body, |_| true))
    })
    .unwrap();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/negated-limit",
                    "records": [
                        {"id": "first", "quote": "FIRST_REC", "finding": "f", "stored_status": "present"},
                        {"id": "second", "quote": "SECOND_REC", "finding": "f", "stored_status": "present"}
                    ]
                })
                .to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::SystemOne)
                        .url(ooo_server.base())
                        .api_key(Key::new(loopback::KEY).unwrap())
                        .model("routine-test-1")
                        .batch(1_u64.try_into().unwrap())
                        .max_requests(Some(4))
                        .retry(Retry::new(1, Duration::ZERO, Duration::from_secs(30)).unwrap())
                        .engine(|_| None)
                },
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert_eq!(error.unwrap().code(), Code::LocalRequestLimit);
    assert_eq!(ooo_server.count(), 4);
    assert_eq!(rows.len(), 1, "only record 2 finished: {rows:?}");
    assert_eq!(rows[0]["position"], 2);
    assert_eq!(rows[0]["answer"]["flag"]["answer"], true);
    assert_eq!(rows[0]["answer"]["why"]["answer"], "negated");

    // Case D: FilterPipeline keeps filter row rules at the request limit: dropped rows produce
    // no row, finished final-step survivors are returned, unfinished survivors are omitted.
    let filter_server = Loopback::start(|request| {
        let body: Value = request.json().unwrap_or_default();
        Reply::json(
            200,
            &answer_all_questions(&body, |text| !text.contains("DROP_ME")),
        )
    })
    .unwrap();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/filter-then-decide",
                    "records": ["KEEP_1", "DROP_ME", "KEEP_3", "KEEP_4"]
                })
                .to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::SystemOne)
                        .url(filter_server.base())
                        .api_key(Key::new(loopback::KEY).unwrap())
                        .model("routine-test-1")
                        .batch(1_u64.try_into().unwrap())
                        .max_requests(Some(5))
                        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
                        .engine(|_| None)
                },
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert_eq!(error.unwrap().code(), Code::LocalRequestLimit);
    assert_eq!(filter_server.count(), 5);
    assert_eq!(rows.len(), 1, "expected 1 finished survivor: {rows:?}");
    let pos = rows[0]["position"].as_u64().unwrap();
    assert!(matches!(pos, 1 | 3 | 4), "unexpected position {pos}");
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"], true);

    // Case E: Request limit hit during step 1 itself: a pre-failed projection record and a
    // record whose step-1 answer skips step 2 are emitted, while a record still needing step 2
    // and a record refused in step 1 are unfinished and never emitted.
    let (step1_arrived, step1_arrival) = mpsc::channel();
    let step1_arrival = Mutex::new(step1_arrival);
    let step1_limit_server = Loopback::start(move |request| {
        let body: Value = request.json().unwrap_or_default();
        if body.to_string().contains("PENDING_STEP1") {
            let _ = step1_arrival
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30));
            return Reply::json(503, &json!({"error": "retry hits limit"}));
        }
        let _ = step1_arrived.send(());
        Reply::json(
            200,
            &answer_all_questions(&body, |text| text.contains("FLAGGED_STEP1")),
        )
    })
    .unwrap();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/negated-limit",
                    "records": [
                        {"id": "bad", "finding": "f", "stored_status": "present"},
                        {"id": "clean", "quote": "CLEAN_STEP1", "finding": "f", "stored_status": "present"},
                        {"id": "flagged", "quote": "FLAGGED_STEP1", "finding": "f", "stored_status": "present"},
                        {"id": "pending", "quote": "PENDING_STEP1", "finding": "f", "stored_status": "present"}
                    ]
                })
                .to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::SystemOne)
                        .url(step1_limit_server.base())
                        .api_key(Key::new(loopback::KEY).unwrap())
                        .model("routine-test-1")
                        .batch(2_u64.try_into().unwrap())
                        .max_requests(Some(2))
                        .retry(Retry::new(1, Duration::ZERO, Duration::from_secs(30)).unwrap())
                        .engine(|_| None)
                },
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert_eq!(error.unwrap().code(), Code::LocalRequestLimit);
    assert_eq!(step1_limit_server.count(), 2);
    assert_eq!(
        rows.len(),
        2,
        "only projection-failed and clean records finished: {rows:?}"
    );
    assert_eq!(rows[0]["position"], 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.missing");
    assert_eq!(rows[1]["position"], 2);
    assert_eq!(rows[1]["status"], "answered");
    assert_eq!(rows[1]["answer"]["flag"]["answer"], false);
    assert!(rows[1]["answer"].get("why").is_none());
}

#[test]
fn multi_step_refused_later_step_keeps_earlier_answers_and_step_one_keeps_fail_fast() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut reg = RoutineRegistry::new();
    reg.register("std:dq/negated-limit", &negated_like_routine_json())
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(reg));
    let six_records: Vec<Value> = (0..6)
        .map(|i| {
            json!({
                "id": format!("r{i}"),
                "quote": format!("YES quote {i}"),
                "finding": "melanoma",
                "stored_status": "present"
            })
        })
        .collect();

    // Case A & B: Step 2 always answered 400 or 429 (after retries) returns all 6 records with
    // step 1 answered and step 2 failed, without aborting the run.
    for (status, max_retries, expected_requests) in [(400_u16, 0_u32, 12_usize), (429, 1, 18)] {
        let server = Loopback::start(move |request| {
            let body: Value = request.json().unwrap_or_default();
            if body.to_string().contains("family_history") {
                return Reply::json(status, &json!({"error": {"message": "refused"}}));
            }
            Reply::json(200, &answer_all_questions(&body, |_| true))
        })
        .unwrap();
        let (rows, error) = drain_until_end(
            allowed
                .call(
                    &json!({
                        "operation": "routine",
                        "action": "run",
                        "id": "std:dq/negated-limit",
                        "records": six_records
                    })
                    .to_string(),
                    || {
                        Settings::default()
                            .with_backend(BackendName::SystemOne)
                            .url(server.base())
                            .api_key(Key::new(loopback::KEY).unwrap())
                            .model("routine-test-1")
                            .batch(1_u64.try_into().unwrap())
                            .retry(
                                Retry::new(max_retries, Duration::ZERO, Duration::from_secs(30))
                                    .unwrap(),
                            )
                            .engine(|_| None)
                    },
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap(),
        );
        assert!(
            error.is_none(),
            "step 2 status {status} should not abort: {error:?}"
        );
        assert_eq!(server.count(), expected_requests);
        assert_eq!(rows.len(), 6);
        for (idx, row) in rows.iter().enumerate() {
            assert_eq!(row["position"].as_u64(), Some((idx + 1) as u64));
            assert_eq!(row["status"], "answered");
            assert_eq!(row["answer"]["flag"]["status"], "answered");
            assert_eq!(row["answer"]["flag"]["answer"], true);
            assert_eq!(row["answer"]["why"]["status"], "failed");
            assert_eq!(row["answer"]["why"]["error"]["code"], "backend.status");
            assert_eq!(row["answer"]["why"]["error"]["http_status"], status);
        }
    }

    // Case C: A 400 after one accepted step-2 request keeps that answer and fails the rest.
    let step2_calls = AtomicUsize::new(0);
    let partial_400_server = Loopback::start(move |request| {
        let body: Value = request.json().unwrap_or_default();
        if body.to_string().contains("family_history")
            && step2_calls.fetch_add(1, Ordering::SeqCst) > 0
        {
            return Reply::json(400, &json!({"error": {"message": "refused"}}));
        }
        Reply::json(200, &answer_all_questions(&body, |_| true))
    })
    .unwrap();
    let (rows, error) = drain_until_end(
        allowed
            .call(
                &json!({
                    "operation": "routine",
                    "action": "run",
                    "id": "std:dq/negated-limit",
                    "records": six_records
                })
                .to_string(),
                || loopback_engine(&partial_400_server),
                Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap(),
    );
    assert!(error.is_none());
    assert_eq!(rows.len(), 6);
    let answered_step2 = rows
        .iter()
        .filter(|row| row["answer"]["why"]["status"] == "answered")
        .count();
    let failed_step2 = rows
        .iter()
        .filter(|row| {
            row["answer"]["why"]["status"] == "failed"
                && row["answer"]["why"]["error"]["http_status"] == 400
        })
        .count();
    assert_eq!((answered_step2, failed_step2), (1, 5));
    assert!(
        rows.iter()
            .all(|row| row["answer"]["flag"]["status"] == "answered")
    );

    // Case D & E: Step 1 keeps today's fail-fast rule: 401 or all-refused first-batch 400 in step
    // one ends the run immediately with zero rows.
    for status in [401_u16, 400] {
        let step1_refused =
            Loopback::start(move |_| Reply::json(status, &json!({"error": "refused"}))).unwrap();
        let (rows, error) = drain_until_end(
            allowed
                .call(
                    &json!({
                        "operation": "routine",
                        "action": "run",
                        "id": "std:dq/negated-limit",
                        "records": six_records
                    })
                    .to_string(),
                    || loopback_engine(&step1_refused),
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap(),
        );
        assert!(rows.is_empty(), "step 1 status {status} emitted {rows:?}");
        let error = error.expect("step 1 refusal must end the run");
        assert_eq!(error.code(), Code::BackendStatus);
        assert_eq!(error.http_status(), Some(status));
    }
}

#[test]
fn multi_step_later_step_auth_error_keeps_finished_records_without_partial_answers() {
    let mut reg = RoutineRegistry::new();
    reg.register("std:dq/negated-limit", &negated_like_routine_json())
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(reg));

    // Case A & B: Step 2 answers 401 and 403 after some records already finished (both records
    // that skipped step 2 and at least one flagged record that finished step 2 before the auth
    // error). Finished records come back in input order, unfinished records are never returned
    // as partial answers, and the auth error ends the run.
    for status in [401_u16, 403] {
        // 17+ flagged records in step 2 with batch=1 exceed the 16-slot reorder window, so
        // YES_00 is guaranteed to finish and be emitted by step 2 before YES_16 is even sent.
        let server = Loopback::start(move |request| {
            let body: Value = request.json().unwrap_or_default();
            let raw = body.to_string();
            if raw.contains("family_history") && (raw.contains("YES_16") || raw.contains("YES_17"))
            {
                return Reply::json(status, &json!({"error": {"message": "unauthorized"}}));
            }
            Reply::json(
                200,
                &answer_all_questions(&body, |text| text.contains("YES_")),
            )
        })
        .unwrap();

        let mut records = vec![
            json!({"id": "bad", "finding": "melanoma", "stored_status": "present"}),
            json!({"id": "clean_early", "quote": "CLEAN_EARLY", "finding": "melanoma", "stored_status": "present"}),
        ];
        for i in 0..18 {
            records.push(json!({
                "id": format!("yes_{i:02}"),
                "quote": format!("YES_{i:02}"),
                "finding": "melanoma",
                "stored_status": "present"
            }));
        }
        records.push(json!({
            "id": "clean_late",
            "quote": "CLEAN_LATE",
            "finding": "melanoma",
            "stored_status": "present"
        }));

        let (rows, error) = drain_until_end(
            allowed
                .call(
                    &json!({
                        "operation": "routine",
                        "action": "run",
                        "id": "std:dq/negated-limit",
                        "records": records
                    })
                    .to_string(),
                    || {
                        Settings::default()
                            .with_backend(BackendName::SystemOne)
                            .url(server.base())
                            .api_key(Key::new(loopback::KEY).unwrap())
                            .model("routine-test-1")
                            .batch(1_u64.try_into().unwrap())
                            .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
                            .engine(|_| None)
                    },
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap(),
        );
        let error = error.expect("step 2 auth refusal must end the run");
        assert_eq!(error.code(), Code::BackendStatus);
        assert_eq!(error.http_status(), Some(status));

        let positions: Vec<u64> = rows
            .iter()
            .map(|row| row["position"].as_u64().unwrap())
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "status {status}: finished rows must be in ascending position order: {positions:?}"
        );
        // Position 1 (pre-failed), position 2 (clean_early), position 3 (YES_00 finished step 2),
        // and position 21 (clean_late) must all be returned; positions 19 (YES_16) and 20 (YES_17)
        // must never be returned as partial answers.
        assert!(
            positions.contains(&1),
            "missing pre-failed row 1: {positions:?}"
        );
        assert!(
            positions.contains(&2),
            "missing clean_early row 2: {positions:?}"
        );
        assert!(
            positions.contains(&3),
            "missing step-2-finished YES_00 row 3: {positions:?}"
        );
        assert!(
            positions.contains(&21),
            "missing clean_late row 21: {positions:?}"
        );
        assert!(
            !positions.contains(&19),
            "unfinished YES_16 leaked: {rows:?}"
        );
        assert!(
            !positions.contains(&20),
            "unfinished YES_17 leaked: {rows:?}"
        );

        for row in &rows {
            let pos = row["position"].as_u64().unwrap();
            if pos == 1 {
                assert_eq!(row["status"], "failed");
                assert_eq!(row["error"]["code"], "record.missing");
            } else if pos == 2 || pos == 21 {
                assert_eq!(row["status"], "answered");
                assert_eq!(row["answer"]["flag"]["status"], "answered");
                assert_eq!(row["answer"]["flag"]["answer"], false);
                assert!(row["answer"].get("why").is_none());
            } else {
                assert_eq!(row["status"], "answered");
                assert_eq!(row["answer"]["flag"]["status"], "answered");
                assert_eq!(row["answer"]["flag"]["answer"], true);
                assert_eq!(row["answer"]["why"]["status"], "answered");
                assert_eq!(row["answer"]["why"]["answer"], "negated");
            }
        }
    }
}

#[test]
fn multi_step_first_step_auth_error_keeps_only_finished_records_after_an_answer() {
    let mut reg = RoutineRegistry::new();
    reg.register("std:dq/negated-limit", &negated_like_routine_json())
        .unwrap();
    let allowed = Allowed::serving()
        .routines(true)
        .routine_registry(Arc::new(reg));

    // A projection failure alone must not count as an answer. With batch size one,
    // 18 requests exceed the 16-slot reorder window, so both the clean record and
    // a record needing step two have reached the routine before the rejection.
    for (before, status) in [(0, 401_u16), (18, 401), (18, 403)] {
        let server = Loopback::start(move |request| {
            let body: Value = request.json().unwrap();
            if body.to_string().contains("REJECT") {
                return Reply::json(status, &json!({"error": "invalid key"}));
            }
            Reply::json(
                200,
                &answer_all_questions(&body, |text| text.contains("YES_")),
            )
        })
        .unwrap();
        let mut records = vec![json!({
            "id": "bad", "finding": "melanoma", "stored_status": "present"
        })];
        for i in 0..=before {
            let quote = if i == before {
                "REJECT".to_owned()
            } else if i == 0 {
                "CLEAN".to_owned()
            } else {
                format!("YES_{i}")
            };
            records.push(json!({
                "id": i.to_string(),
                "quote": quote,
                "finding": "melanoma",
                "stored_status": "present"
            }));
        }
        let request = json!({
            "operation": "routine",
            "action": "run",
            "id": "std:dq/negated-limit",
            "records": records
        });
        let (rows, error) = drain_until_end(
            allowed
                .call(
                    &request.to_string(),
                    || loopback_engine(&server),
                    Language::Rust,
                    OffsetUnit::Utf8,
                )
                .unwrap(),
        );
        let error = error.expect("step 1 auth refusal must end the run");
        assert_eq!(error.code(), Code::BackendStatus);
        assert_eq!(error.http_status(), Some(status));
        if before == 0 {
            assert!(rows.is_empty(), "{rows:?}");
        } else {
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert_eq!(rows[0]["position"], 1);
            assert_eq!(rows[0]["error"]["code"], "record.missing");
            assert_eq!(rows[1]["position"], 2);
            assert_eq!(rows[1]["status"], "answered");
            assert_eq!(rows[1]["answer"]["flag"]["answer"], false);
            assert!(rows[1]["answer"].get("why").is_none());
        }
    }
}
