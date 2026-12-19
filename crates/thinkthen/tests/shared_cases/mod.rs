#![cfg(test)]
//! The shared cases in `conformance/typed`, and how a run of one is compared
//! with its expected rows, for every test that runs them through the general call.
use serde_json::{Value, json};
use std::path::Path;
use thinkthen::{BackendName, results::AnyRow};

/// What a call gave: its results, then the code, class and HTTP status of the
/// error that ended it. A command reports neither class nor status.
pub(crate) type Outcome = (
    Vec<Value>,
    Option<(String, Option<String>, Option<Option<u16>>)>,
);
/// The schema `describe` gives for each result of an operation; for `ask`, a row as
/// the caller reads it.
fn output_schema(name: &str) -> Value {
    let mut call = thinkthen::call(
        r#"{"operation": "describe"}"#,
        || panic!("describe needs no client"),
        thinkthen::Language::Rust,
        thinkthen::OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(thinkthen::Step::Result(description)) = call.next_step() else {
        panic!("describe gives one report");
    };
    let operations = description["operations"].as_array().unwrap();
    let operation = operations
        .iter()
        .find(|operation| operation["name"] == name);
    operation.unwrap()["output"].clone()
}
pub(crate) fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn semantic(value: &mut Value) {
    if let Some(source) = value.get_mut("source").and_then(Value::as_object_mut) {
        for field in ["backend", "model", "question_identity", "service_identity"] {
            source.remove(field);
        }
        if source.is_empty() {
            value.as_object_mut().unwrap().remove("source");
        }
    }
    if let Some(error) = value.get_mut("error").and_then(Value::as_object_mut)
        && error.get("code").and_then(Value::as_str).is_some()
    {
        error.remove("message");
    }
    if value
        .get("function")
        .is_some_and(|function| function == "annotate")
        && let Some(entries) = value.get_mut("answer").and_then(Value::as_object_mut)
    {
        for entry in entries.values_mut() {
            semantic(entry);
        }
    }
}
/// One shared case on one backend wire: its settings and the request the general call takes.
pub(crate) struct Run {
    pub(crate) case: Value,
    pub(crate) backend: BackendName,
    pub(crate) client: Value,
    pub(crate) label: String,
}
impl Run {
    /// The case's request as an ask operation, with its general-call members.
    pub(crate) fn request(&self) -> String {
        let mut request = self.case["request"].clone();
        request["operation"] = "ask".into();
        for (key, value) in self.case["call"].as_object().into_iter().flatten() {
            request[key] = value.clone();
        }
        request.to_string()
    }
}
/// Every shared case, then the cases only the general call can express.
pub(crate) fn runs() -> Vec<Run> {
    listed(&["cases", "call_cases"])
}
/// The cases of the manifest's `lists`, each on every backend wire.
pub(crate) fn listed(lists: &[&str]) -> Vec<Run> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/typed");
    let manifest = read(&directory.join("manifest.json"));
    let mut runs = Vec::new();
    for file in (lists.iter()).flat_map(|list| manifest[*list].as_array().unwrap()) {
        let case = read(&directory.join(file.as_str().unwrap()));
        for backend in manifest["backends"].as_array().unwrap() {
            let backend: BackendName = serde_json::from_value(backend.clone()).unwrap();
            let mut client = manifest["client"].clone();
            if let Some(extra) = case["client"].as_object() {
                for (key, value) in extra {
                    client[key] = value.clone();
                }
            }
            client["backend"] = serde_json::to_value(backend).unwrap();
            let label = format!("{} / {backend:?}", case["name"]);
            runs.push(Run {
                case: case.clone(),
                backend,
                client,
                label,
            });
        }
    }
    runs
}
/// Compare one run with its case: the request count, every row in full, then
/// the error's code, class and status when the case ends in one.
pub(crate) fn compare(
    run: &Run,
    sent: (usize, Vec<String>),
    actual: Outcome,
    identity: &mut Option<String>,
) {
    let (case, backend, label) = (&run.case, run.backend, &run.label);
    let (count, paths) = sent;
    assert_eq!(count as u64, case["requests"].as_u64().unwrap(), "{label}");
    for path in paths {
        assert_eq!(
            path,
            if backend == BackendName::SystemOne {
                "/v1/systemone"
            } else {
                "/v1/decisions"
            }
        );
    }
    let (actual, error) = actual;
    let (expected, expected_error) = match case["expected"]["error"].as_str() {
        Some(code) => {
            let class = case["expected_class"].as_str().unwrap();
            let status = case["expected"]["http_status"].as_u64();
            (case["expected_rows"].clone(), Some((code, class, status)))
        }
        None => (case["expected"].clone(), None),
    };
    match (error, expected_error) {
        (None, None) => {}
        (Some((code, class, status)), Some((expected, expected_class, expected_status))) => {
            assert_eq!(code, expected, "{label}");
            if let Some(class) = class {
                assert_eq!(class, expected_class, "{label}");
            }
            if let Some(status) = status {
                assert_eq!(status.map(u64::from), expected_status, "{label}");
            }
        }
        (error, _) => panic!("{label}: {error:?}"),
    }
    let expected = if expected.is_null() {
        json!([])
    } else {
        expected
    };
    let rows = jsonschema::validator_for(&output_schema("ask")).unwrap();
    let actual: Vec<_> = actual
        .into_iter()
        .map(|mut value| {
            rows.validate(&value)
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            // The failures a kept row names below it are not part of the typed row;
            // general_call.rs checks which positions it names.
            if let Some(failed) = value.as_object_mut().unwrap().remove("failed_before") {
                assert_eq!(case["call"]["kept_only"], true, "{label}");
                let position = value["position"].as_u64().unwrap();
                let failed: Vec<u64> = serde_json::from_value(failed).unwrap();
                assert!(failed.is_sorted() && failed.iter().all(|failed| *failed < position));
            }
            // Whether a filter kept the record follows from the row's own answer;
            // general_call.rs checks it on every filter row.
            if let Some(kept) = value.as_object_mut().unwrap().remove("kept") {
                assert_eq!(value["function"], "filter", "{label}");
                let yes = value["status"] == "answered" && value["answer"] == true;
                assert_eq!(kept, yes, "{label}");
            }
            let row: AnyRow = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&row).unwrap(), value);
            assert_eq!(row.source().backend(), backend);
            assert_eq!(row.source().model(), run.client["model"].as_str().unwrap());
            let hash = row.source().question_identity();
            assert_eq!(hash.len(), 64);
            assert!(hash.chars().all(|character| character.is_ascii_hexdigit()));
            if let Some(identity) = identity {
                assert_eq!(hash, identity);
            } else {
                *identity = Some(hash.to_owned());
            }
            semantic(&mut value);
            value
        })
        .collect();
    assert_eq!(json!(actual), expected, "{label}");
}

/// The cases of the operations other than `ask`, each a whole request run on a
/// stub client. No layer's driver reads them yet.
pub(crate) fn operation_cases() -> Vec<Value> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/typed");
    let manifest = read(&directory.join("manifest.json"));
    let files = manifest["operation_cases"].as_array().unwrap();
    files
        .iter()
        .map(|file| read(&directory.join(file.as_str().unwrap())))
        .collect()
}

/// Whether `actual` holds every member `expected` names: objects member by member,
/// arrays element by element and of the same length, any other value equal. A
/// member expected as null must be absent or null.
fn holds(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            expected.iter().all(|(name, value)| match actual.get(name) {
                Some(found) => holds(found, value),
                None => value.is_null(),
            })
        }
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(found, value)| holds(found, value))
        }
        _ => actual == expected,
    }
}

/// Compare one operation case's results, each checked against the output schema
/// `describe` gives, with the members its `expected` results name.
pub(crate) fn compare_operation(case: &Value, results: &[Value], error: Option<String>) {
    let label = &case["name"];
    assert_eq!(error, None, "{label}");
    let name = case["request"]["operation"].as_str().unwrap();
    let schema = jsonschema::validator_for(&output_schema(name)).unwrap();
    for result in results {
        schema
            .validate(result)
            .unwrap_or_else(|problem| panic!("{label}: {problem}"));
    }
    let actual = Value::Array(results.to_vec());
    assert!(holds(&actual, &case["expected"]), "{label}: {actual}");
}
