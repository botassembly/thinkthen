#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "exercise the shared SQL host's C functions as a database extension calls them"
)]
//! The shared SQL host hands a database finished values: scalars, and JSON whose fields are
//! the database's own type fields, so each database casts them without renaming anything.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    mem::{size_of, zeroed},
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};
use thinkthen_ffi::*;

/// One finished value, owned.
#[derive(Debug, Clone, PartialEq)]
enum Cell {
    Null,
    Text(String),
    Integer(i64),
    Real(f64),
    Boolean(bool),
    Json(Value),
}

/// The columns, in the order the interface rules fix.
const COLUMNS: [&str; 11] = [
    "position",
    "id",
    "answer",
    "probability",
    "status",
    "error_code",
    "error_message",
    "error_http_status",
    "source",
    "detail",
    "id_json",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn new_error() -> HostError {
    // SAFETY: an all-zero error with its size set is THINKTHEN_ERROR_INIT.
    let mut error: HostError = unsafe { zeroed() };
    error.struct_size = size_of::<HostError>() as u32;
    error
}

/// The error's message, freeing it.
unsafe fn taken(error: &mut HostError) -> String {
    // SAFETY: the library wrote this error's message buffer.
    unsafe {
        let message = if error.message.data.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(std::slice::from_raw_parts(
                error.message.data,
                error.message.len,
            ))
            .into_owned()
        };
        thinkthen_error_free(error);
        message
    }
}

fn code(name: &str) -> i32 {
    -(thinkthen::Code::ALL
        .iter()
        .find(|code| code.as_str() == name)
        .unwrap()
        .abi())
}

unsafe fn client(settings: &Value) -> *mut ClientHandle {
    let settings = settings.to_string();
    let mut client = ptr::null_mut();
    // SAFETY: the settings bytes outlive the call and the output slot is exclusive.
    unsafe {
        let mut opened = ptr::null_mut();
        assert_eq!(
            thinkthen_settings_from_json(
                settings.as_ptr(),
                settings.len(),
                &mut opened,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_client_open(opened, &mut client, ptr::null_mut()),
            0
        );
        thinkthen_settings_free(opened);
    }
    client
}

unsafe fn sql_client(settings: &Value) -> *mut ClientHandle {
    let settings = settings.to_string();
    let mut client = ptr::null_mut();
    let mut error = new_error();
    // SAFETY: the settings bytes outlive the call and the output slots are exclusive.
    unsafe {
        let result =
            thinkthen_sql_client_open(settings.as_ptr(), settings.len(), &mut client, &mut error);
        assert_eq!(result, 0, "{:?}", taken(&mut error));
    }
    client
}

unsafe fn read_cell(row: &HostRow, column: u32) -> Cell {
    // SAFETY: an all-zero cell is a valid output slot.
    let mut out: SqlCell = unsafe { zeroed() };
    let mut error = new_error();
    // SAFETY: the row is live, and its text outlives this copy.
    unsafe {
        let result = thinkthen_sql_row_cell(row, column, &mut out, &mut error);
        assert_eq!(result, 0, "{:?}", taken(&mut error));
        let text = || {
            String::from_utf8(std::slice::from_raw_parts(out.text.data, out.text.len).to_vec())
                .unwrap()
        };
        match out.kind {
            THINKTHEN_SQL_NULL => Cell::Null,
            THINKTHEN_SQL_TEXT => Cell::Text(text()),
            THINKTHEN_SQL_INTEGER => Cell::Integer(out.integer),
            THINKTHEN_SQL_REAL => Cell::Real(out.real),
            THINKTHEN_SQL_BOOLEAN => Cell::Boolean(out.boolean == 1),
            THINKTHEN_SQL_JSON => Cell::Json(serde_json::from_str(&text()).unwrap()),
            other => panic!("unknown cell kind {other}"),
        }
    }
}

/// Every row of a call, as its finished columns. Records already in the call go first;
/// `sent` follows at the first request for input, each with its selected JSON id.
unsafe fn rows(call: *mut SqlHandle, sent: &[(&str, Option<&str>)]) -> Vec<Vec<Cell>> {
    // SAFETY: the caller's guarantees are this call's.
    unsafe { rows_then(call, sent).0 }
}

/// As `rows`, with the message of the error the call ended in, if it ended in one.
unsafe fn rows_then(
    call: *mut SqlHandle,
    sent: &[(&str, Option<&str>)],
) -> (Vec<Vec<Cell>>, Option<String>) {
    let mut result = Vec::new();
    let mut failure = None;
    let mut supplied = false;
    let deadline = Instant::now() + Duration::from_secs(60);
    // SAFETY: each row is read, then freed, before the next poll.
    unsafe {
        loop {
            assert!(Instant::now() < deadline, "the call did not finish");
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            let mut error = new_error();
            match thinkthen_sql_call_poll(call, 20, None, ptr::null_mut(), &mut row, &mut error) {
                0 => {
                    result.push(
                        (0..COLUMNS.len() as u32)
                            .map(|n| read_cell(&row, n))
                            .collect(),
                    );
                    thinkthen_row_free(&mut row);
                }
                2 if !supplied => {
                    supplied = true;
                    let records = sent
                        .iter()
                        .map(|(text, _)| SqlInput {
                            kind: thinkthen::records::RecordKind::Text.abi(),
                            data: text.as_ptr(),
                            len: text.len(),
                        })
                        .collect::<Vec<_>>();
                    let ids = sent
                        .iter()
                        .map(|(_, id)| TextView {
                            data: id.map_or(ptr::null(), str::as_ptr),
                            len: id.map_or(0, str::len),
                        })
                        .collect::<Vec<_>>();
                    if !records.is_empty() {
                        let result = thinkthen_sql_call_send_with_ids(
                            call,
                            records.as_ptr(),
                            ids.as_ptr(),
                            records.len(),
                            &mut error,
                        );
                        assert_eq!(result, 0, "{:?}", taken(&mut error));
                    }
                    thinkthen_sql_call_end_input(call);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break,
                other => {
                    let message = taken(&mut error);
                    // Filter still raises its failed records once every row is read.
                    assert!(
                        message.contains(" records failed;"),
                        "call failed with {other}: {message}"
                    );
                    failure = Some(message);
                    break;
                }
            }
        }
    }
    (result, failure)
}

unsafe fn case_rows(name: &str) -> (Value, Vec<Vec<Cell>>) {
    let path = root()
        .join("conformance/typed")
        .join(format!("{name}.json"));
    let case: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let server = loopback::Loopback::case(&case).unwrap();
    let mut settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    if let Some(Value::Object(fields)) = case.get("client") {
        for (key, value) in fields {
            settings[key] = value.clone();
        }
    }
    let request = &case["request"];
    let toolbox = json!({"entries":{"q":{"question":request["question"]}}}).to_string();
    // Each record as a database sends it: text, JSON, or NULL for a missing one.
    let records: Vec<(u32, String)> = request["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| match record {
            Value::Null => (thinkthen::records::RecordKind::Missing.abi(), String::new()),
            Value::String(text) => (thinkthen::records::RecordKind::Text.abi(), text.clone()),
            other => (
                thinkthen::records::RecordKind::Json.abi(),
                other.to_string(),
            ),
        })
        .collect();
    let label = request["name"].as_str().map(|label| TextView {
        data: label.as_ptr(),
        len: label.len(),
    });
    // SAFETY: the client, toolbox, question and call live until their frees below.
    unsafe {
        let client = client(&settings);
        let mut error = new_error();
        let question = if request["question"]["function"] == "annotate" {
            // A toolbox holds plain questions, so annotate's comes as SQL arguments do.
            let questions = request["question"]["questions"].to_string();
            let mut arguments = vec![SqlArgument {
                name: TextView {
                    data: b"questions".as_ptr(),
                    len: 9,
                },
                value: SqlCell {
                    kind: THINKTHEN_SQL_JSON,
                    ..text_cell(&questions)
                },
            }];
            if let Some(field) = request["question"]["field"].as_str() {
                arguments.push(SqlArgument {
                    name: TextView {
                        data: b"field".as_ptr(),
                        len: 5,
                    },
                    value: text_cell(field),
                });
            }
            from_arguments(thinkthen::FunctionName::Annotate, &arguments)
                .unwrap_or_else(|failure| panic!("{name}: {failure:?}"))
        } else {
            let mut opened = ptr::null_mut();
            let result = thinkthen_toolbox_from_json(
                toolbox.as_ptr(),
                toolbox.len(),
                &mut opened,
                &mut error,
            );
            assert_eq!(result, 0, "{name}: {:?}", taken(&mut error));
            let mut question = ptr::null_mut();
            let result =
                thinkthen_toolbox_select(opened, b"q".as_ptr(), 1, &mut question, &mut error);
            assert_eq!(result, 0, "{name}: {:?}", taken(&mut error));
            thinkthen_toolbox_free(opened);
            question
        };
        let mut call = ptr::null_mut();
        let result = thinkthen_sql_call_open_question(
            client,
            question,
            label.as_ref().map_or(ptr::null(), ptr::from_ref),
            &mut call,
            &mut error,
        );
        assert_eq!(result, 0, "{name}: {:?}", taken(&mut error));
        thinkthen_question_free(question);
        // A case's failed records are rows to check, not an error for the call.
        assert_eq!(
            thinkthen_sql_call_set_raise_if_failed(call, 0, ptr::null_mut()),
            0
        );
        // The call asks for its records before it gives a row.
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(
                Instant::now() < deadline,
                "{name}: the call asked for no records"
            );
            match thinkthen_sql_call_poll(call, 20, None, ptr::null_mut(), &mut row, &mut error) {
                2 => break,
                3 => {}
                other => panic!("{name}: poll gave {other}: {:?}", taken(&mut error)),
            }
        }
        let inputs: Vec<SqlInput> = records
            .iter()
            .map(|(kind, data)| SqlInput {
                kind: *kind,
                data: data.as_ptr(),
                len: data.len(),
            })
            .collect();
        if !inputs.is_empty() {
            let result =
                thinkthen_sql_call_send_chunk(call, inputs.as_ptr(), inputs.len(), &mut error);
            assert_eq!(result, 0, "{name}: {:?}", taken(&mut error));
        }
        let rows = rows(call, &[]);
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
        (case, rows)
    }
}

/// A database's type for one column: a record of named fields, a list, a map from text, or
/// a scalar of one cell kind. `Any` is JSON the database stores as it comes.
#[derive(Debug, Clone)]
enum Type {
    Record(Vec<(String, Type)>),
    List(Box<Type>),
    Map(Box<Type>),
    Scalar(&'static str),
    Any,
}

/// DuckDB's column types, from the generator its build runs.
struct Duck {
    answers: BTreeMap<String, Type>,
    details: BTreeMap<String, Type>,
    source: Type,
}

fn duck_scalar(name: &str) -> Type {
    match name {
        "LogicalTypeId::VARCHAR" => Type::Scalar("text"),
        "LogicalTypeId::BOOLEAN" => Type::Scalar("boolean"),
        "LogicalTypeId::DOUBLE" => Type::Scalar("real"),
        "LogicalTypeId::BIGINT" => Type::Scalar("integer"),
        _ => Type::Any,
    }
}

fn duck_type(text: &mut &str) -> Type {
    fn eat(text: &mut &str, prefix: &str) -> bool {
        text.strip_prefix(prefix).map(|rest| *text = rest).is_some()
    }
    if eat(text, "LogicalType::STRUCT({") {
        let mut fields = Vec::new();
        loop {
            assert!(eat(text, "{\""), "{text}");
            let end = text.find('"').unwrap();
            let name = text[..end].to_owned();
            *text = &text[end + 1..];
            assert!(eat(text, ","));
            let field = duck_type(text);
            assert!(eat(text, "}"));
            fields.push((name, field));
            if !eat(text, ",") {
                break;
            }
        }
        assert!(eat(text, "})"), "{text}");
        Type::Record(fields)
    } else if eat(text, "LogicalType::LIST(") {
        let item = duck_type(text);
        assert!(eat(text, ")"));
        Type::List(Box::new(item))
    } else if eat(text, "LogicalType::MAP(LogicalTypeId::VARCHAR,") {
        let value = duck_type(text);
        assert!(eat(text, ")"));
        Type::Map(Box::new(value))
    } else if eat(text, "EnumType({") {
        let end = text.find("})").unwrap();
        *text = &text[end + 2..];
        Type::Scalar("text")
    } else if eat(text, "LogicalType::JSON()") {
        Type::Any
    } else {
        let end = text
            .find(|c: char| !(c.is_alphanumeric() || c == ':' || c == '_'))
            .unwrap_or(text.len());
        let name = &text[..end];
        *text = &text[end..];
        duck_scalar(name)
    }
}

fn duck() -> Duck {
    let output =
        std::env::temp_dir().join(format!("thinkthen-duck-types-{}.hpp", std::process::id()));
    let status = std::process::Command::new("python3")
        .arg(root().join("databases/duckdb/generate-types.py"))
        .arg(&output)
        .status()
        .unwrap();
    assert!(status.success());
    let generated = std::fs::read_to_string(&output).unwrap();
    std::fs::remove_file(&output).unwrap();
    let mut duck = Duck {
        answers: BTreeMap::new(),
        details: BTreeMap::new(),
        source: Type::Any,
    };
    let mut details = false;
    for line in generated.lines() {
        if line.starts_with("string FunctionHelp(") {
            break;
        }
        if line.starts_with("LogicalType DetailType(") {
            details = true;
        }
        if let Some(rest) = line.strip_prefix("LogicalType SourceType() { return ") {
            let mut text = rest;
            duck.source = duck_type(&mut text);
        }
        if let Some(rest) = line.strip_prefix("if (function == \"") {
            let (function, rest) = rest.split_once("\") return ").unwrap();
            let mut text = rest.strip_suffix(';').unwrap();
            let parsed = duck_type(&mut text);
            assert!(text.is_empty(), "{function}: {text}");
            let into = if details {
                &mut duck.details
            } else {
                &mut duck.answers
            };
            into.insert(function.to_owned(), parsed);
        }
    }
    assert_eq!(duck.answers.len(), 9);
    duck
}

/// PostgreSQL's column types, from the extension's install script.
struct Postgres {
    answers: BTreeMap<String, Type>,
    source: Type,
}

fn postgres() -> Postgres {
    let script = std::fs::read_to_string(root().join(concat!(
        "extensions/postgres/thinkthen--",
        env!("CARGO_PKG_VERSION"),
        ".sql"
    )))
    .unwrap();
    let mut composites = BTreeMap::new();
    for line in script.lines() {
        let Some(rest) = line.strip_prefix("CREATE TYPE thinkthen.") else {
            continue;
        };
        let (name, rest) = rest.split_once(" AS ").unwrap();
        let Some(fields) = rest
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(");"))
        else {
            continue;
        };
        let fields = fields
            .split(", ")
            .map(|field| {
                let (name, kind) = field.split_once(' ').unwrap();
                (name.to_owned(), kind.to_owned())
            })
            .collect::<Vec<_>>();
        composites.insert(name.to_owned(), fields);
    }
    fn resolve(kind: &str, composites: &BTreeMap<String, Vec<(String, String)>>) -> Type {
        if let Some(item) = kind.strip_suffix("[]") {
            return Type::List(Box::new(resolve(item, composites)));
        }
        if let Some(fields) = kind
            .strip_prefix("thinkthen.")
            .and_then(|name| composites.get(name))
        {
            return Type::Record(
                fields
                    .iter()
                    .map(|(name, kind)| (name.clone(), resolve(kind, composites)))
                    .collect(),
            );
        }
        match kind {
            "boolean" => Type::Scalar("boolean"),
            "text" | "thinkthen.status" | "thinkthen.error_code" => Type::Scalar("text"),
            "integer" | "bigint" => Type::Scalar("integer"),
            "float8" => Type::Scalar("real"),
            "jsonb" => Type::Any,
            other => panic!("the test does not know PostgreSQL's {other}; add it"),
        }
    }
    let mut answers = BTreeMap::new();
    let mut function = None;
    for line in script.lines() {
        if let Some(rest) = line.strip_prefix("CREATE FUNCTION thinkthen.") {
            // The general call and routine runner are not among the ten question functions.
            function = rest
                .split_once('(')
                .map(|(name, _)| name.to_owned())
                .filter(|name| name != "call" && name != "run");
        } else if let (Some(name), Some(columns)) = (&function, line.strip_prefix("RETURNS TABLE("))
        {
            let kind = columns
                .split(", ")
                .find_map(|column| column.strip_prefix("answer "))
                .unwrap();
            answers.insert(name.clone(), resolve(kind, &composites));
            function = None;
        }
    }
    assert_eq!(answers.len(), 10);
    Postgres {
        answers,
        source: resolve("thinkthen.source", &composites),
    }
}

/// Check one finished value against a database's type for its column: a record has exactly
/// the type's fields, so the database's own cast fills every field and drops none.
fn check(cell: &Cell, kind: &Type, place: &str) {
    match (cell, kind) {
        (Cell::Null, _) | (_, Type::Any) => {}
        (Cell::Json(value), _) => check_json(value, kind, place),
        (Cell::Text(_), Type::Scalar("text"))
        | (Cell::Boolean(_), Type::Scalar("boolean"))
        | (Cell::Integer(_), Type::Scalar("integer"))
        | (Cell::Real(_), Type::Scalar("real")) => {}
        _ => panic!("{place}: {cell:?} is not a {kind:?}"),
    }
}

fn check_json(value: &Value, kind: &Type, place: &str) {
    match (value, kind) {
        (Value::Null, _) | (_, Type::Any) => {}
        (Value::Object(fields), Type::Record(expected)) => {
            let mut names = fields.keys().cloned().collect::<Vec<_>>();
            let mut wanted = expected
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>();
            names.sort();
            wanted.sort();
            assert_eq!(names, wanted, "{place}: {value}");
            for (name, field) in expected {
                check_json(&fields[name], field, &format!("{place}.{name}"));
            }
        }
        (Value::Array(items), Type::List(item)) => {
            for (index, value) in items.iter().enumerate() {
                check_json(value, item, &format!("{place}[{index}]"));
            }
        }
        (Value::Object(fields), Type::Map(item)) => {
            for (name, value) in fields {
                check_json(value, item, &format!("{place}.{name}"));
            }
        }
        (Value::String(_), Type::Scalar("text"))
        | (Value::Bool(_), Type::Scalar("boolean"))
        | (Value::Number(_), Type::Scalar("real")) => {}
        (Value::Number(number), Type::Scalar("integer")) if number.is_i64() => {}
        _ => panic!("{place}: {value} is not a {kind:?}"),
    }
}

/// No object anywhere in a value names a field `start` or `end`, since `end` is a SQL keyword.
fn renamed(value: &Value, place: &str) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| renamed(item, place)),
        Value::Object(fields) => {
            assert!(
                !fields.contains_key("start") && !fields.contains_key("end"),
                "{place}: {value}"
            );
            fields.values().for_each(|item| renamed(item, place));
        }
        _ => {}
    }
}

const CASES: [&str; 10] = [
    "decide-no",
    "filter-rows",
    "choose-tie",
    "tag-field-name",
    "score-weighted",
    "rank-stable-ties",
    "find-unicode",
    "recognize-name",
    "relate-either",
    "annotate-columns",
];

#[test]
fn every_function_finishes_its_columns_in_order_as_each_database_types_them() {
    let duck = duck();
    let postgres = postgres();
    let mut structured = 0;
    for name in CASES {
        // SAFETY: the case owns its loopback until its rows are read.
        let (case, rows) = unsafe { case_rows(name) };
        let function = case["request"]["question"]["function"].as_str().unwrap();
        assert!(!rows.is_empty(), "{name}");
        for (index, row) in rows.iter().enumerate() {
            let place = |column: usize| format!("{name} row {} {}", index + 1, COLUMNS[column]);
            assert!(
                matches!(row[0], Cell::Integer(position) if position >= 1),
                "{}",
                place(0)
            );
            let Cell::Text(status) = &row[4] else {
                panic!("{}", place(4))
            };
            assert!(["answered", "unsure", "failed"].contains(&status.as_str()));
            if status != "answered" {
                assert_eq!(row[2], Cell::Null, "{}", place(2));
            }
            if status != "failed" {
                assert_eq!(row[5], Cell::Null, "{}", place(5));
            }
            assert!(matches!(row[3], Cell::Null | Cell::Real(_)), "{}", place(3));
            for column in [2, 8, 9] {
                if let Cell::Json(value) = &row[column] {
                    renamed(value, &place(column));
                    structured += 1;
                }
            }
            check(&row[8], &duck.source, &place(8));
            check(&row[8], &postgres.source, &place(8));
            check(&row[2], &postgres.answers[function], &place(2));
            if function == "annotate" {
                let questions = case["request"]["question"]["questions"]
                    .as_object()
                    .unwrap();
                if let Cell::Json(Value::Object(answers)) = &row[2] {
                    assert!(answers.keys().eq(questions.keys()), "{}", place(2));
                    assert!(
                        answers
                            .values()
                            .all(|answer| !answer.is_object() || answer.get("status").is_none())
                    );
                }
                let Cell::Json(Value::Object(outcomes)) = &row[9] else {
                    panic!("{}: {:?}", place(9), row[9])
                };
                assert!(
                    outcomes
                        .values()
                        .all(|outcome| outcome.get("status").is_some())
                );
            } else {
                check(&row[2], &duck.answers[function], &place(2));
                check(&row[9], &duck.details[function], &place(9));
            }
            // A record's id comes in its own type and as JSON.
            let Cell::Integer(position) = row[0] else {
                unreachable!()
            };
            if let Some(id) = case["request"]["records"][position as usize - 1].get("id") {
                assert_eq!(row[10], Cell::Json(id.clone()), "{}", place(10));
            }
        }
    }
    assert!(
        structured > 20,
        "too few structured values to check: {structured}"
    );
}

#[test]
fn a_filter_gives_only_the_rows_it_keeps_then_names_its_failed_records() {
    // One kept, two declined and one missing record: only the kept row comes back.
    // SAFETY: the case owns its loopback until its rows are read.
    let (_, rows) = unsafe { case_rows("filter-rows") };
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0][0], Cell::Integer(1));
    assert_eq!(rows[0][2], Cell::Boolean(true));
    // A kept row whose selected id the database cannot store is a failed record, not a row.
    let server = loopback::Loopback::guide_scenario("yes").unwrap();
    let settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    let arguments = [SqlArgument {
        name: TextView {
            data: b"question".as_ptr(),
            len: 8,
        },
        value: text_cell("Is this urgent?"),
    }];
    // SAFETY: every handle lives until its free below.
    unsafe {
        let client = client(&settings);
        let built = from_arguments(thinkthen::FunctionName::Filter, &arguments).unwrap();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_question(
                client,
                built,
                ptr::null(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(built);
        assert_eq!(
            thinkthen_sql_call_refuse_zero_bytes(call, 1, ptr::null_mut()),
            0
        );
        let (rows, failure) = rows_then(
            call,
            &[
                ("first", Some("17")),
                ("second", Some("NaN")),
                ("third", None),
            ],
        );
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
        let positions: Vec<_> = rows.iter().map(|row| row[0].clone()).collect();
        assert_eq!(positions, [Cell::Integer(1), Cell::Integer(3)]);
        let failure = failure.expect("the failed record is named when the rows end");
        assert!(
            failure.starts_with("1 of 3 records failed; the first, at position 2"),
            "{failure}"
        );
    }
}

#[test]
fn a_filter_settles_the_records_it_declines_though_they_give_no_row() {
    // Every record is declined, so none comes back, yet each is settled, so a database
    // that holds its sent records can free them all.
    let server = loopback::Loopback::guide_scenario("no").unwrap();
    let settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    let arguments = [SqlArgument {
        name: TextView {
            data: b"question".as_ptr(),
            len: 8,
        },
        value: text_cell("Is this urgent?"),
    }];
    let sent = ["first", "second", "third", "fourth", "fifth"];
    // SAFETY: every handle lives until its free below.
    unsafe {
        assert_eq!(thinkthen_sql_call_settled(ptr::null()), 0);
        let client = client(&settings);
        let built = from_arguments(thinkthen::FunctionName::Filter, &arguments).unwrap();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_question(
                client,
                built,
                ptr::null(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(built);
        assert_eq!(thinkthen_sql_call_settled(call), 0);
        let records = sent
            .iter()
            .map(|text| SqlInput {
                kind: thinkthen::records::RecordKind::Text.abi(),
                data: text.as_ptr(),
                len: text.len(),
            })
            .collect::<Vec<_>>();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut supplied = false;
        loop {
            assert!(Instant::now() < deadline, "the call did not finish");
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            let mut error = new_error();
            match thinkthen_sql_call_poll(call, 20, None, ptr::null_mut(), &mut row, &mut error) {
                0 => panic!("a declined record gave a row"),
                2 if !supplied => {
                    supplied = true;
                    let result = thinkthen_sql_call_send_chunk(
                        call,
                        records.as_ptr(),
                        records.len(),
                        &mut error,
                    );
                    assert_eq!(result, 0, "{:?}", taken(&mut error));
                    thinkthen_sql_call_end_input(call);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break,
                other => panic!("call failed with {other}: {}", taken(&mut error)),
            }
        }
        assert_eq!(thinkthen_sql_call_settled(call), sent.len() as u64);
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
    }
}

#[test]
fn a_relation_always_says_whether_it_holds_either_way() {
    // SAFETY: the case owns its loopback until its rows are read.
    let (_, rows) = unsafe { case_rows("relate-either") };
    let Cell::Json(Value::Array(relations)) = &rows[0][2] else {
        panic!("{:?}", rows[0][2])
    };
    assert!(!relations.is_empty());
    for relation in relations {
        assert!(relation["either"].is_boolean(), "{relation}");
        assert!(relation["source"]["start_offset"].is_u64(), "{relation}");
    }
}

#[test]
fn a_selected_id_comes_back_on_its_own_row_typed_and_as_json() {
    let server = loopback::Loopback::guide_scenario("yes").unwrap();
    let settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    let question = "Is this urgent?";
    let arguments = [SqlArgument {
        name: TextView {
            data: b"question".as_ptr(),
            len: 8,
        },
        value: text_cell(question),
    }];
    // SAFETY: every handle lives until its free below.
    unsafe {
        let client = client(&settings);
        let built = from_arguments(thinkthen::FunctionName::Decide, &arguments).unwrap();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_question(
                client,
                built,
                ptr::null(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(built);
        let rows = rows(
            call,
            &[
                ("first", Some("17")),
                ("second", None),
                ("third", Some("\"ticket-3\"")),
            ],
        );
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0][1], Cell::Integer(17));
        assert_eq!(rows[0][10], Cell::Json(json!(17)));
        assert_eq!(rows[1][1], Cell::Null);
        assert_eq!(rows[1][10], Cell::Null);
        assert_eq!(rows[2][1], Cell::Text("ticket-3".into()));
        assert_eq!(rows[2][10], Cell::Json(json!("ticket-3")));
        assert!(rows.iter().all(|row| matches!(row[2], Cell::Boolean(_))));
    }
}

fn text_cell(text: &str) -> SqlCell {
    SqlCell {
        kind: THINKTHEN_SQL_TEXT,
        boolean: 0,
        integer: 0,
        real: 0.0,
        text: TextView {
            data: text.as_ptr(),
            len: text.len(),
        },
    }
}

fn number_cell(kind: u32, integer: i64, real: f64) -> SqlCell {
    SqlCell {
        kind,
        boolean: 0,
        integer,
        real,
        text: TextView {
            data: ptr::null(),
            len: 0,
        },
    }
}

unsafe fn from_arguments(
    function: thinkthen::FunctionName,
    arguments: &[SqlArgument],
) -> Result<*mut QuestionHandle, (i32, String)> {
    let mut question = ptr::null_mut();
    let mut error = new_error();
    // SAFETY: the arguments' text outlives the call and the output slots are exclusive.
    unsafe {
        let result = thinkthen_sql_question_from_arguments(
            function.abi(),
            arguments.as_ptr(),
            arguments.len(),
            &mut question,
            &mut error,
        );
        if result == 0 {
            Ok(question)
        } else {
            assert!(question.is_null());
            Err((result, taken(&mut error)))
        }
    }
}

/// The question JSON a set of SQL arguments builds.
fn built(
    function: thinkthen::FunctionName,
    arguments: &[(&str, SqlCell)],
) -> Result<Value, (i32, String)> {
    let arguments = arguments
        .iter()
        .map(|(name, value)| SqlArgument {
            name: TextView {
                data: name.as_ptr(),
                len: name.len(),
            },
            value: SqlCell {
                kind: value.kind,
                boolean: value.boolean,
                integer: value.integer,
                real: value.real,
                text: TextView {
                    data: value.text.data,
                    len: value.text.len,
                },
            },
        })
        .collect::<Vec<_>>();
    // SAFETY: the question lives until its free below.
    unsafe {
        let question = from_arguments(function, &arguments)?;
        if function == thinkthen::FunctionName::Annotate {
            // A toolbox holds no annotate question, so once C has built it, its JSON comes
            // from the core's SQL admission that the C function calls.
            thinkthen_question_free(question);
            let cells = arguments
                .iter()
                .map(|argument| {
                    let text = |view: &TextView| {
                        std::str::from_utf8(std::slice::from_raw_parts(view.data, view.len))
                            .unwrap()
                            .to_owned()
                    };
                    let cell = match argument.value.kind {
                        THINKTHEN_SQL_TEXT => {
                            thinkthen::layer::SqlCell::Text(text(&argument.value.text))
                        }
                        THINKTHEN_SQL_JSON => {
                            thinkthen::layer::SqlCell::Json(text(&argument.value.text))
                        }
                        _ => thinkthen::layer::SqlCell::Null,
                    };
                    (text(&argument.name), cell)
                })
                .collect::<Vec<_>>();
            let cells = cells
                .iter()
                .map(|(name, cell)| (name.as_str(), cell.clone()))
                .collect::<Vec<_>>();
            let built = thinkthen::layer::sql_question_arguments(function, &cells)
                .unwrap()
                .build()
                .unwrap();
            return Ok(serde_json::to_value(built).unwrap());
        }
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        // A saved toolbox holds the question's JSON under its entry.
        let mut toolbox = ptr::null_mut();
        assert_eq!(thinkthen_toolbox_new(&mut toolbox, ptr::null_mut()), 0);
        assert_eq!(
            thinkthen_toolbox_insert(toolbox, b"q".as_ptr(), 1, question, ptr::null_mut()),
            0
        );
        assert_eq!(
            thinkthen_toolbox_to_json(toolbox, &mut out, ptr::null_mut()),
            0
        );
        let saved: Value =
            serde_json::from_slice(std::slice::from_raw_parts(out.data, out.len)).unwrap();
        thinkthen_buffer_free(&mut out);
        thinkthen_toolbox_free(toolbox);
        thinkthen_question_free(question);
        Ok(saved["entries"]["q"]["question"].clone())
    }
}

#[test]
fn sql_arguments_build_the_question_each_function_asks() {
    use thinkthen::FunctionName::*;
    let choose = built(
        Choose,
        &[
            ("question", text_cell("Which team owns this?")),
            ("choices", text_cell(r#"["billing","shipping"]"#)),
            (
                "descriptions",
                text_cell(r#"{"billing":"Money questions"}"#),
            ),
            ("threshold", number_cell(THINKTHEN_SQL_REAL, 0, 0.6)),
            ("field", text_cell("/body")),
            ("name", number_cell(THINKTHEN_SQL_NULL, 0, 0.0)),
        ],
    );
    // name is the call's, so a NULL name is left out and any other is refused here.
    let choose = choose.unwrap();
    assert_eq!(choose["function"], "choose");
    assert_eq!(choose["question"], "Which team owns this?");
    assert_eq!(
        choose["choices"],
        json!([{"name":"billing","description":"Money questions"},"shipping"])
    );
    assert_eq!(choose["threshold"], 0.6);
    assert_eq!(choose["field"], "/body");
    let decide = built(
        Decide,
        &[
            ("question", text_cell("Is it urgent?")),
            ("low", number_cell(THINKTHEN_SQL_REAL, 0, 0.2)),
            ("high", number_cell(THINKTHEN_SQL_INTEGER, 1, 0.0)),
            ("yes_means", text_cell("It needs an answer today.")),
        ],
    )
    .unwrap();
    assert_eq!(decide["yes_means"], "It needs an answer today.");
    assert!(!decide["threshold"].is_null(), "{decide}");
    let rank = built(
        Rank,
        &[
            ("question", text_cell("How urgent?")),
            ("levels", text_cell(r#"["low","high"]"#)),
            ("top", number_cell(THINKTHEN_SQL_INTEGER, 2, 0.0)),
        ],
    )
    .unwrap();
    assert_eq!(rank["levels"], json!(["low", "high"]));
    assert_eq!(rank["top"], 2);
    let json_kind = |text: &'static str| SqlCell {
        kind: THINKTHEN_SQL_JSON,
        ..text_cell(text)
    };
    let recognize = built(Recognize, &[("kinds", json_kind(r#"["person"]"#))]).unwrap();
    assert_eq!(recognize["kinds"], json!(["person"]));
    let relate = built(
        Relate,
        &[
            (
                "rules",
                json_kind(
                    r#"[{"source":"person","target":"organization","relation":"works_for"}]"#,
                ),
            ),
            ("threshold", number_cell(THINKTHEN_SQL_REAL, 0, 0.7)),
        ],
    )
    .unwrap();
    assert_eq!(relate["rules"][0]["relation"], "works_for");
    assert_eq!(relate["threshold"], 0.7);
    let annotate = built(
        Annotate,
        &[(
            "questions",
            text_cell(r#"{"ready":{"function":"decide","question":"Ready?"}}"#),
        )],
    )
    .unwrap();
    assert_eq!(annotate["questions"]["ready"]["function"], "decide");
}

#[test]
fn sql_arguments_that_ask_nothing_valid_are_refused_with_the_argument_named() {
    use thinkthen::FunctionName::*;
    let argument = code("usage.argument");
    let refused = |function, arguments: &[(&str, SqlCell)]| built(function, arguments).unwrap_err();
    let (code_seen, message) = refused(
        Tag,
        &[
            ("question", text_cell("Which topics?")),
            ("labels", text_cell("refund")),
        ],
    );
    assert_eq!(code_seen, argument);
    assert!(
        message.contains("labels must be a JSON array of text"),
        "{message}"
    );
    let (code_seen, message) = refused(
        Choose,
        &[
            ("question", text_cell("Which team?")),
            ("choices", text_cell(r#"["billing","shipping"]"#)),
            ("descriptions", text_cell(r#"{"account":"Logins"}"#)),
        ],
    );
    assert_eq!(code_seen, argument);
    assert!(message.contains("'account'"), "{message}");
    let (code_seen, message) = refused(
        Decide,
        &[
            ("question", text_cell("Ready?")),
            ("colour", text_cell("red")),
        ],
    );
    assert_eq!(code_seen, argument);
    assert!(message.contains("colour"), "{message}");
    let (code_seen, _) = refused(
        Rank,
        &[
            ("question", text_cell("How urgent?")),
            ("levels", text_cell(r#"["low","high"]"#)),
            ("top", text_cell("two")),
        ],
    );
    assert_eq!(code_seen, argument);
    // An argument another function takes is refused by name, not as a question error.
    for (function, arguments) in [
        (
            Annotate,
            vec![(
                "rules",
                text_cell(r#"[{"source":"a","target":"b","relation":"c"}]"#),
            )],
        ),
        (
            Decide,
            vec![
                ("question", text_cell("Ready?")),
                ("choices", text_cell(r#"["yes","no"]"#)),
            ],
        ),
        (
            Choose,
            vec![
                ("question", text_cell("Which team?")),
                ("choices", text_cell(r#"["billing","shipping"]"#)),
                (
                    "questions",
                    text_cell(r#"{"a":{"function":"decide","question":"A?"}}"#),
                ),
            ],
        ),
        (
            Score,
            vec![
                ("question", text_cell("How urgent?")),
                ("levels", text_cell(r#"["low","high"]"#)),
                ("top", number_cell(THINKTHEN_SQL_INTEGER, 2, 0.0)),
            ],
        ),
        (
            Rank,
            vec![
                ("question", text_cell("How urgent?")),
                ("levels", text_cell(r#"["low","high"]"#)),
                ("top", number_cell(THINKTHEN_SQL_INTEGER, 0, 0.0)),
            ],
        ),
    ] {
        let (code_seen, message) = refused(function, &arguments);
        assert_eq!(code_seen, argument, "{function:?}: {message}");
    }
    // A question that is not valid keeps the shared question error.
    let (code_seen, _) = refused(Choose, &[("question", text_cell("Which team?"))]);
    assert_eq!(code_seen, code("usage.question"));
    // Filter takes one cut; a band is refused with the SQL function that takes one.
    let (code_seen, message) = refused(
        Filter,
        &[
            ("question", text_cell("Keep?")),
            ("low", number_cell(THINKTHEN_SQL_REAL, 0, 0.2)),
            ("high", number_cell(THINKTHEN_SQL_REAL, 0, 0.8)),
        ],
    );
    assert_eq!(code_seen, code("usage.threshold"));
    assert!(message.contains("thinkthen_decide"), "{message}");
}

#[test]
fn an_id_that_is_not_json_is_refused_before_anything_is_sent() {
    let server = loopback::Loopback::guide_scenario("yes").unwrap();
    let settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    let arguments = [SqlArgument {
        name: TextView {
            data: b"question".as_ptr(),
            len: 8,
        },
        value: text_cell("Is this urgent?"),
    }];
    // SAFETY: every handle lives until its free below.
    unsafe {
        let client = client(&settings);
        let built = from_arguments(thinkthen::FunctionName::Decide, &arguments).unwrap();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_question(
                client,
                built,
                ptr::null(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(built);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline);
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            match thinkthen_sql_call_poll(
                call,
                20,
                None,
                ptr::null_mut(),
                &mut row,
                ptr::null_mut(),
            ) {
                2 => break,
                3 => {}
                other => panic!("unexpected event {other}"),
            }
        }
        let record = "first";
        let input = SqlInput {
            kind: thinkthen::records::RecordKind::Text.abi(),
            data: record.as_ptr(),
            len: record.len(),
        };
        let id = "ticket-1";
        let ids = [TextView {
            data: id.as_ptr(),
            len: id.len(),
        }];
        let mut error = new_error();
        assert_eq!(
            thinkthen_sql_call_send_with_ids(call, &input, ids.as_ptr(), 1, &mut error),
            code("usage.abi")
        );
        taken(&mut error);
        // So is a count of records with no records.
        assert_eq!(
            thinkthen_sql_call_send_chunk(call, ptr::null(), 1, &mut error),
            code("usage.abi")
        );
        taken(&mut error);
        thinkthen_sql_call_end_input(call);
        assert!(rows(call, &[]).is_empty(), "a refused chunk sent a record");
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
    }
}

#[test]
fn a_general_row_postgres_cannot_store_fails_on_its_own() {
    // SAFETY: the client and call live until their frees below.
    unsafe {
        let client = sql_client(&json!({"backend":"stub"}));
        let request =
            json!({"operation":"ask","question":{"function":"decide","question":"Ready?"},
            "records":[{"id":"zero\u{0}id","text":"first"},{"id":"plain","text":"second"}]})
            .to_string();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_json(
                client,
                request.as_ptr(),
                request.len(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_sql_call_refuse_zero_bytes(call, 1, ptr::null_mut()),
            0
        );
        let mut rows = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline);
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            let mut error = new_error();
            match thinkthen_sql_call_poll_json(
                call,
                20,
                None,
                ptr::null_mut(),
                &mut out,
                &mut error,
            ) {
                0 => {
                    let value: Value =
                        serde_json::from_slice(std::slice::from_raw_parts(out.data, out.len))
                            .unwrap();
                    thinkthen_buffer_free(&mut out);
                    rows.push(value);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break,
                other => panic!("ask failed with {other}: {}", taken(&mut error)),
            }
        }
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
        assert_eq!(rows.len(), 2, "{rows:?}");
        let zero = rows.iter().find(|row| row["position"] == 1).unwrap();
        assert_eq!(zero["status"], "failed", "{zero}");
        assert_eq!(zero["error"]["code"], "record.json", "{zero}");
        assert!(zero.get("id").is_none(), "{zero}");
        let plain = rows.iter().find(|row| row["position"] == 2).unwrap();
        assert_ne!(plain["status"], "failed", "{plain}");
        assert_eq!(plain["id"], "plain");
    }
}

/// Open a database call from request JSON and read it as a general table function does:
/// every result, or the code and message the open or a read ended in.
unsafe fn general_results(
    client: *mut ClientHandle,
    request: &Value,
) -> Result<Vec<Value>, (i32, String)> {
    let request = request.to_string();
    let mut results = Vec::new();
    // SAFETY: the client is live; the call and each buffer are freed before return.
    unsafe {
        let mut call = ptr::null_mut();
        let mut error = new_error();
        let opened = thinkthen_sql_call_open_json(
            client,
            request.as_ptr(),
            request.len(),
            &mut call,
            &mut error,
        );
        if opened != 0 {
            assert!(call.is_null());
            return Err((opened, taken(&mut error)));
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let ended = loop {
            assert!(Instant::now() < deadline);
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            let mut error = new_error();
            match thinkthen_sql_call_poll_json(
                call,
                20,
                None,
                ptr::null_mut(),
                &mut out,
                &mut error,
            ) {
                0 => {
                    let result =
                        serde_json::from_slice(std::slice::from_raw_parts(out.data, out.len))
                            .unwrap();
                    thinkthen_buffer_free(&mut out);
                    results.push(result);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break Ok(results),
                other => break Err((other, taken(&mut error))),
            }
        };
        thinkthen_sql_call_free(call);
        ended
    }
}

/// Every result of a request the general call runs within a database's limits, with no
/// database in between.
fn plain_results(request: &Value) -> Vec<Value> {
    let mut call = thinkthen::Allowed::serving()
        .call(
            &request.to_string(),
            || unreachable!("a local operation opens no client"),
            thinkthen::Language::Sql,
            thinkthen::OffsetUnit::CodePoints,
        )
        .unwrap();
    let mut results = Vec::new();
    loop {
        match call.next_step().unwrap() {
            thinkthen::Step::Result(value) => results.push(value),
            thinkthen::Step::Finished => break results,
            other => panic!("{request}: {other:?}"),
        }
    }
}

#[test]
fn the_general_table_function_gives_the_general_calls_json() {
    let path = root().join("conformance/typed/operation-audit.json");
    let case: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut audit = case["request"].clone();
    let labels = json!({"operation":"labels","question":audit["manifest"]["question"],
        "answers":[{"id":7,"answer":false},{"id":2,"answer":true}]});
    // SAFETY: the client lives until its free below.
    unsafe {
        let client = sql_client(&json!({"backend":"stub"}));
        // A database's labels go straight into its audit as the key, as in any language.
        let labeled = general_results(client, &labels).unwrap();
        audit["key"] = labeled[0]["labels"].clone();
        for request in [labels, audit, json!({"operation":"describe"})] {
            let seen = general_results(client, &request);
            assert_eq!(seen, Ok(plain_results(&request)), "{request}");
        }
        thinkthen_client_free(client);
    }
}

const SPAN: [&str; 2] = ["start", "end"];
const SQL_SPAN: [&str; 2] = ["start_offset", "end_offset"];

/// A value with every integer span spelled `to` where it was spelled `from`.
fn spelled(value: &Value, from: [&str; 2], to: [&str; 2]) -> Value {
    match value {
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| spelled(item, from, to)).collect())
        }
        Value::Object(fields) => {
            let span = from
                .iter()
                .all(|key| fields.get(*key).is_some_and(Value::is_u64));
            Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| {
                        let key = match from.iter().position(|name| *name == key.as_str()) {
                            Some(index) if span => to[index].to_owned(),
                            _ => key.clone(),
                        };
                        (key, spelled(item, from, to))
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

#[test]
fn a_databases_own_results_go_back_into_its_general_calls() {
    let path = root().join("conformance/typed/find-unicode.json");
    let case: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let server = loopback::Loopback::case(&case).unwrap();
    let settings = json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY});
    let question = &case["request"]["question"];
    // A request as SQL writes it gives what the general call gives for it written plainly,
    // with its spans as SQL says them.
    let same = |client: *mut ClientHandle, request: &Value| -> Vec<Value> {
        // SAFETY: the client is live until its free below.
        let seen = unsafe { general_results(client, request) }.unwrap();
        let plain = plain_results(&spelled(request, SQL_SPAN, SPAN));
        assert_eq!(
            Value::Array(seen.clone()),
            spelled(&Value::Array(plain), SPAN, SQL_SPAN),
            "{request}"
        );
        seen
    };
    // SAFETY: the client lives until its free below.
    unsafe {
        let client = client(&settings);
        let asked =
            json!({"operation":"ask","question":question,"records":case["request"]["records"]});
        let asked = general_results(client, &asked).unwrap();
        let answer = asked[0]["answer"].clone();
        assert!(answer["start_offset"].is_u64(), "{answer}");
        let ran = same(
            client,
            &json!({"operation":"run","question":question,"rows":asked}),
        );
        let gold = json!({"start_offset":answer["start_offset"],"end_offset":answer["end_offset"]});
        let labeled = same(
            client,
            &json!({"operation":"labels","question":question,"answers":[{"id":1,"answer":gold}]}),
        );
        let audit = json!({"operation":"audit","manifest":ran[0]["manifest"],"rows":ran[0]["rows"],
            "key":labeled[0]["labels"]});
        same(client, &audit);
        // admit checks such a request as opening it would.
        same(client, &json!({"operation":"admit","request":audit}));
        // A repeated member is refused, as the plain call refuses it, not read as its last.
        let repeated = format!(
            r#"{{"operation":"run","question":{question},"rows":{},"rows":[]}}"#,
            Value::Array(asked)
        );
        let mut call = ptr::null_mut();
        let mut error = new_error();
        let opened = thinkthen_sql_call_open_json(
            client,
            repeated.as_ptr(),
            repeated.len(),
            &mut call,
            &mut error,
        );
        let message = taken(&mut error);
        assert_eq!(opened, code("usage.question"), "{message}");
        assert!(
            message.contains("request.rows") && message.contains("repeated field"),
            "{message}"
        );
        assert!(call.is_null());
        thinkthen_client_free(client);
    }
}

/// An interrupt check that says stop from its second call on, counting in its context.
unsafe extern "C" fn second_probe_stops(context: *mut std::ffi::c_void) -> u8 {
    // SAFETY: the context is the test's counter, live through the poll.
    let probes = unsafe { &*context.cast::<std::sync::atomic::AtomicU32>() };
    u8::from(probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1)
}

#[test]
fn an_interrupt_during_the_wait_stops_a_general_call_as_cancelled() {
    // SAFETY: the client and call live until their frees below.
    unsafe {
        let client = sql_client(&json!({"backend":"stub"}));
        let request = json!({"operation":"describe"}).to_string();
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_sql_call_open_json(
                client,
                request.as_ptr(),
                request.len(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        // The check passes before the wait and stops the call after it, when a result is
        // already ready: the result is not handed over.
        let probes = std::sync::atomic::AtomicU32::new(0);
        let mut out = Buffer {
            data: ptr::null_mut(),
            len: 0,
        };
        let mut error = new_error();
        let result = thinkthen_sql_call_poll_json(
            call,
            20,
            Some(second_probe_stops),
            ptr::from_ref(&probes).cast_mut().cast(),
            &mut out,
            &mut error,
        );
        let message = taken(&mut error);
        assert_eq!(result, code("local.cancelled"), "{message}");
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
    }
}

#[test]
fn a_general_table_function_asks_a_question_only_with_the_ask_operation() {
    let question = json!({"function":"filter","question":"Keep?"});
    let records = json!(["first", null]);
    // SAFETY: the client lives until its free below.
    unsafe {
        let client = sql_client(&json!({"backend":"stub"}));
        // The ask operation gives every row, each saying whether the filter kept it, and a
        // failed record as its own row: what the general call gives in every language.
        let asked = json!({"operation":"ask","question":question,"records":records});
        let rows = general_results(client, &asked).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0]["kept"].is_boolean(), "{}", rows[0]);
        assert_eq!(rows[1]["status"], "failed", "{}", rows[1]);
        assert_eq!(rows[1]["kept"], false, "{}", rows[1]);
        // The same request with no operation is not a second way to ask, with a database
        // filter function's kept-only rows: it is refused as the general call refuses it.
        let bare = json!({"question":question,"records":records});
        let (seen, message) = general_results(client, &bare).unwrap_err();
        assert_eq!(seen, code("usage.question"));
        let general = thinkthen::call(
            &bare.to_string(),
            || unreachable!("a request with no operation opens no client"),
            thinkthen::Language::Sql,
            thinkthen::OffsetUnit::CodePoints,
        )
        .unwrap_err();
        assert_eq!(message, general.message());
        thinkthen_client_free(client);
    }
}

#[test]
fn the_general_table_function_refuses_files_programs_and_other_backends() {
    // SAFETY: the client lives until its free below.
    unsafe {
        let client = sql_client(&json!({"backend":"stub"}));
        let open = |request: &Value| {
            let request = request.to_string();
            let mut call = ptr::null_mut();
            let mut error = new_error();
            let result = thinkthen_sql_call_open_json(
                client,
                request.as_ptr(),
                request.len(),
                &mut call,
                &mut error,
            );
            if result == 0 {
                Ok(call)
            } else {
                assert!(call.is_null());
                Err((result, taken(&mut error)))
            }
        };
        let not_allowed = code("usage.not-allowed");
        for request in [
            json!({"operation":"experiment","action":"run","spec":"/etc/thinkthen/refund.json"}),
            json!({"operation":"experiment","action":"run","spec":"refund.json","allow_shell":true}),
        ] {
            let (seen, message) = open(&request).unwrap_err();
            assert_eq!(seen, not_allowed, "{request}: {message}");
        }
        // describe is allowed, and a general result's JSON comes whole.
        let call = open(&json!({"operation":"describe"})).unwrap();
        let mut results = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline);
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            let mut error = new_error();
            match thinkthen_sql_call_poll_json(
                call,
                20,
                None,
                ptr::null_mut(),
                &mut out,
                &mut error,
            ) {
                0 => {
                    let value: Value =
                        serde_json::from_slice(std::slice::from_raw_parts(out.data, out.len))
                            .unwrap();
                    thinkthen_buffer_free(&mut out);
                    results.push(value);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break,
                other => panic!("describe failed with {other}: {:?}", taken(&mut error)),
            }
        }
        thinkthen_sql_call_free(call);
        assert_eq!(results.len(), 1);
        assert!(results[0].to_string().contains("\"ask\""), "{}", results[0]);
        // An ask call's rows come back as JSON with SQL's span names.
        let call = open(
            &json!({"operation":"ask","question":{"function":"find","question":"Which line?"},
            "records":["first line\nsecond line"]}),
        )
        .unwrap();
        let mut rows = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline);
            let mut out = Buffer {
                data: ptr::null_mut(),
                len: 0,
            };
            match thinkthen_sql_call_poll_json(
                call,
                20,
                None,
                ptr::null_mut(),
                &mut out,
                ptr::null_mut(),
            ) {
                0 => {
                    let value: Value =
                        serde_json::from_slice(std::slice::from_raw_parts(out.data, out.len))
                            .unwrap();
                    thinkthen_buffer_free(&mut out);
                    rows.push(value);
                }
                2 => thinkthen_sql_call_end_input(call),
                3 => {}
                1 => break,
                other => panic!("ask failed with {other}"),
            }
        }
        thinkthen_sql_call_free(call);
        assert_eq!(rows.len(), 1);
        renamed(&rows[0], "ask row");
        // A question call is not read as general results, and the other way round.
        let call = open(&json!({"operation":"describe"})).unwrap();
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        let mut error = new_error();
        assert_eq!(
            thinkthen_sql_call_poll(call, 20, None, ptr::null_mut(), &mut row, &mut error),
            code("usage.function")
        );
        taken(&mut error);
        thinkthen_sql_call_free(call);
        thinkthen_client_free(client);
    }
}
