#![cfg(test)]
//! External C consumers read the canonical corpus without a JSON parser.
use crate::support;
use loopback::{KEY, Loopback};
use serde_json::{Value, json};
use std::path::Path;
fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn discriminator(value: &mut Value, registry: &Value, key: &str, domain: &str) {
    if value[key].is_string() {
        assert!(
            registry[domain]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == value[key])
        );
        return;
    }
    let number = value[key].as_u64().unwrap();
    value[key] = registry[domain]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["value"].as_u64() == Some(number))
        .unwrap()["name"]
        .clone();
}
fn normalize(value: &mut Value, registry: &Value, backend: &Value, model: &Value) {
    discriminator(value, registry, "function", "functions");
    discriminator(value, registry, "status", "statuses");
    if let Some(source) = value.get_mut("source") {
        discriminator(source, registry, "backend", "backends");
        assert_eq!(&source["backend"], backend);
        assert_eq!(&source["model"], model);
        let identity = source["question_identity"].as_str().unwrap();
        assert_eq!(identity.len(), 64);
        assert!(identity.chars().all(|c| c.is_ascii_hexdigit()));
        let source = source.as_object_mut().unwrap();
        for field in ["backend", "model", "question_identity", "service_identity"] {
            source.remove(field);
        }
        if source.is_empty() {
            value.as_object_mut().unwrap().remove("source");
        }
    }
    if value["function"] == "annotate"
        && let Some(entries) = value.get_mut("answer").and_then(Value::as_object_mut)
    {
        for child in entries.values_mut() {
            normalize(child, registry, backend, model);
        }
    }
}
/// typed-projections.c's arguments for a case: settings, the question saved in a toolbox (an
/// annotate's entries one by one, with F for its field and E for each entry), C to cancel, R
/// for the run's name, and each record as T or J and its hex bytes, or N when missing.
fn arguments(client: &Value, case: &Value) -> Vec<String> {
    let (request, question) = (&case["request"], &case["request"]["question"]);
    let hex = |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02x}")).collect() };
    let mut options = Vec::new();
    let mut saved = json!({"q": {"question": question}});
    if question["function"] == "annotate" {
        saved = json!({});
        for (name, entry) in question["questions"].as_object().unwrap() {
            saved[name] = json!({"question": entry});
            options.push(format!("E{name}"));
        }
        options.extend(question["field"].as_str().map(|field| format!("F{field}")));
    }
    if case["cancelled"] == true {
        options.push("C".to_owned());
    }
    options.extend(request["name"].as_str().map(|name| format!("R{name}")));
    for record in request["records"].as_array().unwrap() {
        options.push(match record {
            Value::Null => "N".to_owned(),
            Value::String(text) => format!("T{}", hex(text)),
            other => format!("J{}", hex(&other.to_string())),
        });
    }
    let mut arguments = vec![client.to_string(), json!({"entries": saved}).to_string()];
    arguments.extend(options);
    arguments
}
#[test]
fn typed_c_projections_preserve_every_answer_detail_error_and_id_through_both_wires() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let directory = root.join("conformance/typed");
    let manifest = read(&directory.join("manifest.json"));
    let registry = read(&root.join("schemas/contract.json"));
    let mut failures = Vec::new();
    for entry in manifest["cases"].as_array().unwrap() {
        let case = read(&directory.join(entry.as_str().unwrap()));
        // A refusal at open has no row to read; the C general call's shared-case test pins it.
        let refusal = case["expected"]["error"].as_str();
        if refusal.is_some_and(|code| code.starts_with("usage.")) {
            continue;
        }
        for backend in manifest["backends"].as_array().unwrap() {
            let checked = std::panic::catch_unwind(|| {
                let server = Loopback::case(&case).unwrap();
                let mut client = manifest["client"].clone();
                if let Some(extra) = case["client"].as_object() {
                    for (key, value) in extra {
                        client[key] = value.clone();
                    }
                }
                client["backend"] = backend.clone();
                client["url"] = json!(server.base());
                let key = if backend == "systemone" {
                    "THINKTHEN_API_KEY"
                } else {
                    "OPENAI_API_KEY"
                };
                let output = support::command("thinkthen-typed-projections")
                    .args(arguments(&client, &case))
                    .env(key, KEY)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{} / {}: {}",
                    case["name"],
                    backend,
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(server.count() as u64, case["requests"].as_u64().unwrap());
                let actual: Vec<Value> = String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .map(|line| {
                        let mut value: Value = serde_json::from_str(line).unwrap();
                        if value.get("function").is_some() {
                            normalize(&mut value, &registry, backend, &manifest["client"]["model"]);
                        }
                        value
                    })
                    .collect();
                assert_eq!(
                    json!(actual),
                    if case["expected"].is_object() {
                        json!([case["expected"]])
                    } else {
                        case["expected"].clone()
                    },
                    "{} / {}",
                    case["name"],
                    backend
                );
            });
            if checked.is_err() {
                failures.push(format!("{} / {}", case["name"], backend));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
#[test]
fn typed_c_builders_and_sized_outputs_keep_their_ownership_contract() {
    let result = support::command("thinkthen-typed-consumer")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn database_caller_gets_missing_bad_and_invalid_records_as_failed_rows() {
    let result = support::command("thinkthen-typed-sql").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn typed_c_execution_names_match_named_requests_and_toolbox_selection_stays_unnamed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let options = read(&root.join("construction/options.json"));
    let registry = read(&root.join("schemas/contract.json"));
    for named in options.as_array().unwrap().iter().filter(|case| {
        matches!(
            case["name"].as_str(),
            Some("named-choose-domain" | "named-rank-levels")
        )
    }) {
        let unnamed_name = named["name"]
            .as_str()
            .unwrap()
            .replacen("named-", "unnamed-", 1);
        let unnamed = options
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == unnamed_name)
            .unwrap();
        let request = &named["request"];
        let question = &request["question"];
        let function = question["function"].as_str().unwrap();
        let domain = if function == "choose" {
            "choices"
        } else {
            "levels"
        };
        let arguments = |mode: &str, settings: &Value, name: &str| {
            vec![
                mode.to_owned(),
                settings.to_string(),
                function.to_owned(),
                question["question"].as_str().unwrap().to_owned(),
                question[domain][0].as_str().unwrap().to_owned(),
                question[domain][1].as_str().unwrap().to_owned(),
                name.to_owned(),
                request["records"][0].as_str().unwrap().to_owned(),
                request["records"][1].as_str().unwrap().to_owned(),
            ]
        };
        for mode in ["named", "unnamed", "selected"] {
            let output = support::command("thinkthen-typed-consumer")
                .args(arguments(
                    mode,
                    &named["client"],
                    request["name"].as_str().unwrap(),
                ))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let rows: Vec<Value> = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| {
                    let mut row: Value = serde_json::from_str(line).unwrap();
                    discriminator(&mut row, &registry, "function", "functions");
                    discriminator(&mut row, &registry, "status", "statuses");
                    if let Some(probability) = row.get_mut("probability") {
                        *probability = json!(probability.as_f64().unwrap());
                    }
                    row
                })
                .collect();
            assert_eq!(
                json!(rows),
                if mode == "named" {
                    &named["expected"]
                } else {
                    &unnamed["expected"]
                }
                .clone(),
                "{mode}"
            );
        }
        let server =
            Loopback::case(&read(&root.join("conformance/typed/choose-tie.json"))).unwrap();
        let settings = json!({"backend":"systemone", "url":server.base()});
        for invalid in ["", "   "] {
            let output = support::command("thinkthen-typed-consumer")
                .args(arguments("invalid", &settings, invalid))
                .env("THINKTHEN_API_KEY", KEY)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim(),
                "usage.name"
            );
            assert_eq!(server.count(), 0);
        }
    }
}
