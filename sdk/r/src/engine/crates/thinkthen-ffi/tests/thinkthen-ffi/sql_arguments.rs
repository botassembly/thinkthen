#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "build SQL client settings through the C functions a database extension calls"
)]
//! A database hands the shared SQL host its own setting and argument names. The host owns
//! which names exist, and they are the published schemas' names.
use serde_json::{Value, json};
use std::{collections::BTreeSet, mem::size_of, path::Path, ptr};
use thinkthen_ffi::*;

fn schema(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn code(name: &str) -> i32 {
    -thinkthen::Code::ALL
        .iter()
        .find(|code| code.as_str() == name)
        .unwrap()
        .abi()
}

enum Given<'a> {
    Null,
    Text(&'a str),
    Integer(i64),
    Real(f64),
}

/// The settings JSON the host builds from a database's settings, or its refusal.
fn settings(given: &[(&str, Given<'_>)]) -> Result<String, (i32, String)> {
    let arguments: Vec<SqlArgument> = given
        .iter()
        .map(|(name, value)| {
            let mut cell = SqlCell {
                kind: THINKTHEN_SQL_NULL,
                boolean: 0,
                integer: 0,
                real: 0.0,
                text: TextView {
                    data: ptr::null(),
                    len: 0,
                },
            };
            match value {
                Given::Null => {}
                Given::Text(text) => {
                    cell.kind = THINKTHEN_SQL_TEXT;
                    cell.text = TextView {
                        data: text.as_ptr(),
                        len: text.len(),
                    };
                }
                Given::Integer(number) => {
                    cell.kind = THINKTHEN_SQL_INTEGER;
                    cell.integer = *number;
                }
                Given::Real(number) => {
                    cell.kind = THINKTHEN_SQL_REAL;
                    cell.real = *number;
                }
            }
            SqlArgument {
                name: TextView {
                    data: name.as_ptr(),
                    len: name.len(),
                },
                value: cell,
            }
        })
        .collect();
    // SAFETY: the arguments' text outlives the call; the buffer and error are freed here.
    unsafe {
        let mut out: Buffer = std::mem::zeroed();
        let mut error: HostError = std::mem::zeroed();
        error.struct_size = size_of::<HostError>() as u32;
        let result = thinkthen_sql_settings_from_arguments(
            arguments.as_ptr(),
            arguments.len(),
            &mut out,
            &mut error,
        );
        if result == 0 {
            let text =
                String::from_utf8(std::slice::from_raw_parts(out.data, out.len).to_vec()).unwrap();
            thinkthen_buffer_free(&mut out);
            Ok(text)
        } else {
            assert!(out.data.is_null());
            let message = String::from_utf8_lossy(std::slice::from_raw_parts(
                error.message.data,
                error.message.len,
            ))
            .into_owned();
            thinkthen_error_free(&mut error);
            Err((result, message))
        }
    }
}

#[test]
fn settings_built_from_a_databases_arguments_open_a_client() {
    let built = settings(&[
        ("backend", Given::Text("stub")),
        ("model", Given::Null),
        ("batch", Given::Integer(4)),
        ("max_retries", Given::Integer(0)),
        ("attempt_timeout_ms", Given::Integer(5000)),
    ])
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&built).unwrap(),
        json!({"backend":"stub","batch":4,"retry":{"max_retries":0,"attempt_timeout_ms":5000}})
    );
    // The same settings give the same text, so a database can tell when they change.
    assert_eq!(
        built,
        settings(&[
            ("attempt_timeout_ms", Given::Integer(5000)),
            ("max_retries", Given::Integer(0)),
            ("batch", Given::Integer(4)),
            ("backend", Given::Text("stub")),
        ])
        .unwrap()
    );
    assert_eq!(settings(&[]).unwrap(), "{}");
    // SAFETY: the settings outlive the call, and the client is freed.
    unsafe {
        let mut client = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_client_open(built.as_ptr(), built.len(), &mut client, ptr::null_mut()),
            0
        );
        thinkthen_client_free(client);
    }
}

#[test]
fn a_database_cannot_choose_an_address_a_key_or_a_request_limit() {
    for name in ["url", "api_key", "key_source", "max_requests"] {
        // Even a NULL value is refused: the name itself is not a database's to give.
        for value in [Given::Text("https://example.invalid"), Given::Null] {
            let (result, message) = settings(&[(name, value)]).unwrap_err();
            assert_eq!(result, code("usage.settings"), "{name}: {message}");
            assert!(message.contains(&format!("settings.{name}")), "{message}");
        }
    }
    for (name, value, part) in [
        ("colour", Given::Text("red"), "colour"),
        ("batch", Given::Text("four"), "batch must be a whole number"),
        ("batch", Given::Real(4.5), "batch must be a whole number"),
        ("backend", Given::Integer(1), "backend must be text"),
    ] {
        let (result, message) = settings(&[(name, value)]).unwrap_err();
        assert_eq!(result, code("usage.settings"), "{name}: {message}");
        assert!(message.contains(part), "{message}");
    }
}

#[test]
fn a_missing_argument_list_or_name_is_refused_without_being_read() {
    // SAFETY: the outputs are exclusive, and each error is freed.
    unsafe {
        let mut out: Buffer = std::mem::zeroed();
        let mut error: HostError = std::mem::zeroed();
        error.struct_size = size_of::<HostError>() as u32;
        // A count with no list to count.
        assert_eq!(
            thinkthen_sql_settings_from_arguments(ptr::null(), 1, &mut out, &mut error),
            code("usage.abi")
        );
        assert!(out.data.is_null());
        thinkthen_error_free(&mut error);
        // A name with a length and no bytes is no setting's name.
        let unnamed = SqlArgument {
            name: TextView {
                data: ptr::null(),
                len: 7,
            },
            value: SqlCell {
                kind: THINKTHEN_SQL_NULL,
                boolean: 0,
                integer: 0,
                real: 0.0,
                text: TextView {
                    data: ptr::null(),
                    len: 0,
                },
            },
        };
        assert_eq!(
            thinkthen_sql_settings_from_arguments(&unnamed, 1, &mut out, &mut error),
            code("usage.settings")
        );
        assert!(out.data.is_null());
        thinkthen_error_free(&mut error);
    }
}

/// The settings SQL exposes, as `extensions/rules.py` reads them from the client schema: every
/// client setting but the four a database may not choose, and each retry setting, a duration
/// under its whole-millisecond name only. True for a retry setting.
fn schema_settings() -> Vec<(String, bool)> {
    let client = schema("client.schema.json");
    let retry = client["$defs"]["Retry"]["properties"].as_object().unwrap();
    let top = client["properties"].as_object().unwrap().keys();
    top.filter(|name| !["api_key", "url", "retry", "max_requests"].contains(&name.as_str()))
        .map(|name| (name.clone(), false))
        .chain(
            retry
                .keys()
                .filter(|name| {
                    name.strip_suffix("_seconds")
                        .is_none_or(|stem| !retry.contains_key(&format!("{stem}_ms")))
                })
                .map(|name| (name.clone(), true)),
        )
        .collect()
}

#[test]
fn every_setting_the_client_schema_gives_sql_is_one_the_host_builds() {
    let names = schema_settings();
    assert!(names.len() >= 6, "{names:?}");
    for (name, retry) in names {
        let text = ["backend", "model"].contains(&name.as_str());
        let value = if text {
            Given::Text("stub")
        } else {
            Given::Integer(1)
        };
        let built: Value = serde_json::from_str(&settings(&[(&name, value)]).unwrap()).unwrap();
        let expected: Value = if text { json!("stub") } else { json!(1) };
        if retry {
            assert_eq!(built, json!({"retry": {name.clone(): expected}}), "{name}");
        } else {
            assert_eq!(built, json!({name.clone(): expected}), "{name}");
        }
    }
}

#[test]
fn each_functions_sql_arguments_are_the_request_schemas_names() {
    let request = schema("request.schema.json");
    let functions = request["$defs"]["RawQuestion"]["oneOf"].as_array().unwrap();
    assert_eq!(functions.len(), 10);
    for row in functions {
        let properties = row["properties"].as_object().unwrap();
        let function: thinkthen::FunctionName =
            serde_json::from_value(properties["function"]["const"].clone()).unwrap();
        let mut names: BTreeSet<&str> = properties
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "function")
            .collect();
        // A band is two SQL arguments. Filter takes them so the host can explain their refusal.
        let threshold = &properties.get("threshold");
        let band = threshold.is_some_and(|threshold| {
            threshold.get("anyOf").is_some()
                || threshold["$ref"]
                    .as_str()
                    .is_some_and(|name| name.ends_with("/Threshold"))
        });
        if band || function == thinkthen::FunctionName::Filter {
            names.extend(["low", "high"]);
        }
        // Answers with names take a description each, which SQL gives as one argument.
        if ["choices", "labels", "levels"]
            .iter()
            .any(|list| names.contains(list))
        {
            names.insert("descriptions");
        }
        let taken: BTreeSet<&str> = thinkthen::layer::sql_argument_names(function)
            .iter()
            .copied()
            .collect();
        assert_eq!(taken, names, "{function:?}");
    }
}
