#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "open SQL clients through the C functions a database extension calls"
)]
//! A database reads a configuration file only when the server's owner names it, never the
//! home one, and admits its settings and its administrator's policy before a client opens.
//! Each test runs itself again as a child process with its own variables, so it chooses what
//! the environment says and can read every warning the child writes.
use serde_json::{Value, json};
use std::{mem::size_of, path::Path, process::Command, ptr};
use thinkthen_ffi::*;

const CHILD: &str = "THINKTHEN_SQL_CONFIG_TEST_CHILD";

/// Whom the database administrator lets a client ask.
#[derive(Clone, Copy)]
enum Policy<'a> {
    /// A database with no administrator policy, as SQLite and DuckDB are.
    None,
    /// PostgreSQL with no backends allowed by name: only the default backend and model.
    Default,
    /// PostgreSQL's allowed backend:model entries.
    Allowed(&'a str),
}

/// Open a SQL client, returning its result code and error message, and freeing what it made.
fn open(settings: &str) -> (i32, String) {
    open_under(settings, Policy::None)
}

fn open_under(settings: &str, policy: Policy<'_>) -> (i32, String) {
    let mut client = ptr::null_mut();
    // SAFETY: the settings outlive the call; the client and error are freed before return.
    unsafe {
        let mut error: HostError = std::mem::zeroed();
        error.struct_size = size_of::<HostError>() as u32;
        let (allowed, allowed_len) = match policy {
            Policy::Allowed(allowed) => (allowed.as_ptr(), allowed.len()),
            Policy::None | Policy::Default => (ptr::null(), 0),
        };
        let result = if matches!(policy, Policy::None) {
            thinkthen_sql_client_open(settings.as_ptr(), settings.len(), &mut client, &mut error)
        } else {
            thinkthen_sql_client_open_with_policy(
                settings.as_ptr(),
                settings.len(),
                allowed,
                allowed_len,
                &mut client,
                &mut error,
            )
        };
        let message = if error.message.data.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(std::slice::from_raw_parts(
                error.message.data,
                error.message.len,
            ))
            .into_owned()
        };
        thinkthen_error_free(&mut error);
        thinkthen_client_free(client);
        (result, message)
    }
}

fn code(name: &str) -> i32 {
    -thinkthen::Code::ALL
        .iter()
        .find(|code| code.as_str() == name)
        .unwrap()
        .abi()
}

#[test]
fn a_database_reads_only_the_configuration_file_its_owner_names() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    rerun("sql_config::a_database_reads_only_the_configuration_file_its_owner_names");
}

#[test]
fn a_databases_settings_and_policy_are_admitted_before_its_client_opens() {
    if std::env::var_os(CHILD).is_some() {
        admission();
        return;
    }
    rerun("sql_config::a_databases_settings_and_policy_are_admitted_before_its_client_opens");
}

/// Run `test` again as a child with a home configuration file that must not be read, a file
/// its owner could name, and no backend chosen by the environment.
fn rerun(test: &str) {
    let root = std::env::temp_dir().join(format!(
        "thinkthen-sql-config-{}-{}",
        std::process::id(),
        test.len()
    ));
    let home = root.join("home");
    std::fs::create_dir_all(home.join("thinkthen")).unwrap();
    // A home file that fails to parse: reading it would fail or warn, naming its path.
    std::fs::write(home.join("thinkthen/config.json"), "{ not json").unwrap();
    let owned = root.join("owned.json");
    std::fs::write(
        &owned,
        json!({"backends": {"owned": {
            "format": "openai",
            "address": "http://127.0.0.1:9/v1",
            "model": "owned-model",
            "key_variable": "OWNED_SERVICE_KEY"
        }}})
        .to_string(),
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads", "1"])
        .env(CHILD, &owned)
        .env("XDG_CONFIG_HOME", &home)
        .env("HOME", &root)
        .env("OWNED_SERVICE_KEY", "synthetic-owned")
        .env_remove("THINKTHEN_SQL_CONFIG")
        .env_remove("THINKTHEN_BACKEND")
        .output()
        .unwrap();
    let written = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_dir_all(&root).unwrap();
    assert!(output.status.success(), "{written}");
    assert!(written.contains("test result: ok. 1 passed"), "{written}");
    assert!(
        !written.contains(home.to_str().unwrap()),
        "a warning named the home file: {written}"
    );
}

/// The child's checks, with the home and named files its parent made.
fn child() {
    let owned = std::env::var(CHILD).unwrap();
    let home = std::env::var("XDG_CONFIG_HOME").unwrap();
    let names_home = |message: &str| message.contains(&home) || message.contains("config.json");
    let settings = r#"{"backend":"owned"}"#;
    // The home file is a person's, not the database server's, so it is not read, even
    // when it fails to parse.
    let (result, message) = open(settings);
    assert_eq!(result, code("usage.backend"), "{message}");
    assert!(!names_home(&message), "{message}");
    assert_eq!(open(r#"{"backend":"stub"}"#).0, 0);
    assert!(Path::new(&owned).is_absolute());
    // SAFETY: this child runs one test on one thread, so nothing else reads the environment.
    unsafe { std::env::set_var("THINKTHEN_SQL_CONFIG", &owned) };
    let (result, message) = open(settings);
    assert_eq!(
        result, 0,
        "the named configuration file was not read: {message}"
    );
    // SAFETY: as above.
    unsafe { std::env::set_var("THINKTHEN_SQL_CONFIG", "thinkthen/config.json") };
    for settings in [settings, r#"{"backend":"stub"}"#] {
        let (result, message) = open(settings);
        assert_eq!(result, code("usage.settings"), "{message}");
        assert!(!message.contains(&home), "{message}");
    }
}

/// The second child's checks: what a database may set, and what its administrator allows.
fn admission() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../conformance/public-contract/sql.json"
    ))
    .unwrap();
    for case in cases {
        let policy = case.get("policy").map_or(Policy::None, |policy| {
            Policy::Allowed(policy.as_str().unwrap())
        });
        let (result, message) = open_under(case["settings"].as_str().unwrap(), policy);
        assert_eq!(result, code(case["code"].as_str().unwrap()), "{case}");
        if let Some(expected) = case.get("message") {
            assert_eq!(message, expected.as_str().unwrap(), "{case}");
        }
    }
    // A database's caller chooses no address, key, key source or request limit.
    for field in ["url", "api_key", "key_source", "max_requests"] {
        let (result, message) = open(&format!("{{\"{field}\":null}}"));
        assert_eq!(result, code("usage.settings"), "{field}: {message}");
    }
    let stub = r#"{"backend":"stub"}"#;
    for (settings, policy, expected) in [
        (stub, Policy::Default, "usage.sql-selection"),
        ("{}", Policy::Allowed(""), "usage.sql-selection"),
        (stub, Policy::Allowed("systemone:*"), "usage.sql-selection"),
        ("{}", Policy::Allowed("null"), "usage.sql-policy"),
        (
            stub,
            Policy::Allowed(r#"{"stub":"stub"}"#),
            "usage.sql-policy",
        ),
    ] {
        let (result, message) = open_under(settings, policy);
        assert_eq!(result, code(expected), "{settings}: {message}");
    }
    let named = r#"{"backend":"stub","model":"ignored"}"#;
    assert_eq!(open_under(named, Policy::Allowed("stub:*")).0, 0);
    assert_eq!(open(named).0, 0);
    // With no policy, a database chooses any backend whose key the server holds.
    // SAFETY: this child runs one test on one thread, so nothing else reads the environment.
    unsafe { std::env::set_var("OPENAI_API_KEY", "synthetic-key") };
    assert_eq!(open(r#"{"backend":"openai","model":"custom-model"}"#).0, 0);
    // The backend the environment names is the one the policy admits or refuses.
    // SAFETY: as above.
    unsafe { std::env::set_var("THINKTHEN_BACKEND", "stub") };
    assert_eq!(open("{}").0, 0);
    assert_eq!(open_under("{}", Policy::Allowed("stub:*")).0, 0);
    assert_eq!(
        open_under("{}", Policy::Allowed("systemone:*")).0,
        code("usage.sql-selection")
    );
    // SAFETY: as above.
    unsafe { std::env::set_var("THINKTHEN_BACKEND", "unknown-backend") };
    assert_eq!(
        open_under("{}", Policy::Allowed("stub:*")).0,
        code("usage.backend")
    );
}
