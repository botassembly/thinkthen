#![cfg(test)]
//! Named local backend selection through the command.
#![cfg(feature = "command")]

#[path = "../../loopback/src/lib.rs"]
pub mod loopback;
mod support;

use std::io::Write;
use std::process::{Output, Stdio};

use loopback::{Loopback, Reply};
use serde_json::json;

#[test]
fn command_selects_configured_backends_and_prefers_explicit_model() {
    let system = Loopback::noul(0.9).unwrap();
    let openai = Loopback::start(|_| {
        Reply::json(
            200,
            &json!({"answers":[{"type":"predicate","probability":0.1}]}),
        )
    })
    .unwrap();
    let config_home = tempfile::tempdir().unwrap();
    let xdg = config_home.path().join(".config");
    let config = xdg.join("thinkthen");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.json"),
        json!({
            "backend": "first",
            "backends": {
                "first": {
                    "format": "systemone",
                    "address": system.base(),
                    "model": "first-file-model",
                    "key_variable": "FIRST_SERVICE_KEY",
                    "price_per_call": 0.001
                },
                "second": {
                    "format": "openai",
                    "address": openai.base(),
                    "model": "second-file-model",
                    "key_variable": "SECOND_SERVICE_KEY",
                    "price_per_token": 0.000001
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let run = |environment: &[(&str, &str)], options: &[&str]| -> Output {
        let mut child = support::command()
            .env("HOME", config_home.path())
            .env("USERPROFILE", config_home.path())
            .envs(environment.iter().copied())
            .env("FIRST_SERVICE_KEY", "synthetic-first")
            .env("SECOND_SERVICE_KEY", "synthetic-second")
            .args(["decide", "Is it urgent?"])
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"Please respond now.")
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let first = run(&[], &[]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, b"true\n");
    let second = run(
        &[
            ("XDG_CONFIG_HOME", xdg.to_str().unwrap()),
            ("THINKTHEN_BACKEND", "second"),
            ("THINKTHEN_MODEL", "env-model"),
        ],
        &[],
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(second.stdout, b"false\n");
    let override_result = run(
        &[
            ("THINKTHEN_BACKEND", "first"),
            ("THINKTHEN_MODEL", "env-model"),
        ],
        &["--backend", "second", "--model", "flag-model"],
    );
    assert!(
        override_result.status.success(),
        "{}",
        String::from_utf8_lossy(&override_result.stderr)
    );
    assert_eq!(override_result.stdout, b"false\n");

    let first = system.requests();
    let second = openai.requests();
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 2);
    assert_eq!(first[0].path, "/v1/systemone");
    assert!(first[0].header("authorization") == Some("Bearer synthetic-first"));
    assert_eq!(first[0].json().unwrap()["model"], "first-file-model");
    for (request, model) in second.iter().zip(["env-model", "flag-model"]) {
        assert_eq!(request.path, "/v1/decisions");
        assert!(request.header("authorization") == Some("Bearer synthetic-second"));
        assert_eq!(request.json().unwrap()["model"], model);
    }
}

#[test]
fn malformed_config_reports_no_contents_and_version_works_offline() {
    let config_home = tempfile::tempdir().unwrap();
    let config = config_home.path().join("thinkthen");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(
        config.join("config.json"),
        r#"{"api_key":"synthetic-canary"}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        support::command()
            .env("XDG_CONFIG_HOME", config_home.path())
            .args(args)
            .output()
            .unwrap()
    };
    let ignored = String::from_utf8(run(&["decide", "Ready?", "record"]).stderr).unwrap();
    assert!(
        ignored.starts_with("thinkthen: warning: ignoring "),
        "{ignored}"
    );
    assert!(!ignored.contains("synthetic-canary"));
    assert!(run(&["--version"]).status.success());
    std::fs::write(
        config.join("config.json"),
        json!({"backends": {"text": {
            "format": "openai",
            "address": "https://text.example.com/v1",
            "model": "text-model",
            "key_variable": "TEXT_SERVICE_KEY",
            "images": true
        }}})
        .to_string(),
    )
    .unwrap();
    let images = run(&["decide", "Ready?", "record"]);
    assert_eq!(support::reported(&images), "usage.settings");
    assert!(String::from_utf8_lossy(&images.stderr).contains("systemone"));
}

/// Run `decide` on one record with `config` as the file, against `server` as System One.
fn decide_with_config(config: &serde_json::Value, server: &Loopback) -> (Output, String) {
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join(".config/thinkthen");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("config.json");
    std::fs::write(&path, serde_json::to_string_pretty(config).unwrap()).unwrap();
    let output = decide(
        support::command()
            .env("HOME", home.path())
            .env("THINKTHEN_URL", server.base())
            .env("THINKTHEN_API_KEY", "synthetic-system"),
    );
    (output, path.display().to_string())
}

/// Run `command` as `decide` on one record given on standard input.
fn decide(command: &mut std::process::Command) -> Output {
    let mut child = command
        .args(["decide", "Is it urgent?"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Please respond now.")
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn a_file_in_an_older_shape_is_ignored_with_one_warning() {
    let server = Loopback::noul(0.9).unwrap();
    let old = json!({
        "schema": "thinkthen.config/1",
        "backends": {"liquid": {"requests_per_minute": 30}}
    });
    let (output, path) = decide_with_config(&old, &server);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert_eq!(output.stdout, b"true\n");
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    assert!(lines[0].starts_with("thinkthen: warning: ignoring "));
    assert!(lines[0].contains(&path) && lines[0].contains("\"backends\""));
    assert_eq!(server.count(), 1);
}

#[test]
fn a_current_file_with_a_wrong_value_or_broken_syntax_still_fails() {
    // Ignoring these would drop the chosen backend and send records to System One.
    let server = Loopback::noul(0.9).unwrap();
    let route = json!({"format": "openia", "address": "https://text.example.com/v1",
                       "model": "text-model", "key_variable": "TEXT_SERVICE_KEY"});
    for config in [
        json!({"backend": "text", "backends": {"text": route}}),
        json!({"backends": {"systemone": {"price_per_tokens": 0.000001}}}),
        json!({"backends": {"systemone": {"price_per_token": "0.000001"}}}),
        json!({"backends": {"openai": {"request_input_tokens": 260}}}),
    ] {
        let (output, _) = decide_with_config(&config, &server);
        assert_eq!(support::reported(&output), "usage.settings", "{config}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("openia"));
    }
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join("thinkthen");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("config.json"), r#"{"backend": "text",}"#).unwrap();
    let broken = support::command()
        .env("XDG_CONFIG_HOME", home.path())
        .env("THINKTHEN_URL", server.base())
        .env("THINKTHEN_API_KEY", "synthetic-system")
        .args(["decide", "Is it urgent?", "record"])
        .output()
        .unwrap();
    assert_eq!(support::reported(&broken), "usage.settings");
    assert_eq!(server.count(), 0);
}

#[test]
fn a_price_alone_extends_a_built_in_backend() {
    let server = Loopback::noul(0.1).unwrap();
    let priced = json!({"backends": {"systemone": {"price_per_input_token": 0.000001}}});
    let (output, _) = decide_with_config(&priced, &server);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"false\n");
    assert!(output.stderr.is_empty());
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/systemone");
    assert!(requests[0].header("authorization") == Some("Bearer synthetic-system"));
    assert_eq!(
        requests[0].json().unwrap()["model"],
        thinkthen::BackendName::SystemOne.default_model()
    );
}

#[test]
fn the_file_sets_how_often_a_failed_request_is_resent() {
    let server = Loopback::start(|_| Reply::json(503, &json!({"error": "unavailable"}))).unwrap();
    let once = json!({"retry": {"max_retries": 1, "initial_backoff_ms": 0}});
    let (output, _) = decide_with_config(&once, &server);
    assert_eq!(support::reported(&output), "backend.status");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("warning"));
    assert_eq!(server.count(), 2);
    let (output, _) = decide_with_config(&json!({"retry": {"max_retries": 11}}), &server);
    assert_eq!(support::reported(&output), "usage.settings");
    assert_eq!(server.count(), 2);
}

#[test]
fn a_source_build_reports_a_development_version() {
    let output = support::command().arg("--version").output().unwrap();
    let banner = String::from_utf8(output.stdout).unwrap();
    let release = format!("thinkthen {}", thinkthen::VERSION);
    let build = banner
        .strip_prefix(&format!("{release}+"))
        .unwrap_or_default();
    assert!(!build.trim().is_empty(), "{banner}");
    assert!(banner.ends_with('\n') && !build.trim().contains(char::is_whitespace));
}

#[test]
fn a_request_token_charge_decides_whether_a_long_text_goes_once() {
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join(".config/thinkthen");
    std::fs::create_dir_all(&directory).unwrap();
    let toolbox = home.path().join("toolbox.json");
    std::fs::write(
        &toolbox,
        r#"{"questions":{"a":{"function":"decide","question":"Is it urgent?"},"b":{"function":"decide","question":"Is it polite?"}}}"#,
    )
    .unwrap();
    let record = home.path().join("record.txt");
    let text = "Please respond now. ".repeat(100);
    std::fs::write(&record, &text).unwrap();
    // The built-in charge sends this text once; a larger one, up to the largest
    // the file can hold, keeps quoting it.
    for (charge, state) in [
        (None, text.as_str()),
        (Some(1000), "Each question quotes the text it asks about."),
        (
            Some(u64::MAX),
            "Each question quotes the text it asks about.",
        ),
    ] {
        let config = charge.map_or_else(
            || json!({}),
            |tokens| json!({"backends": {"systemone": {"request_input_tokens": tokens}}}),
        );
        std::fs::write(directory.join("config.json"), config.to_string()).unwrap();
        let server = Loopback::noul(0.9).unwrap();
        let output = support::command()
            .env("HOME", home.path())
            .env("THINKTHEN_URL", server.base())
            .env("THINKTHEN_API_KEY", "synthetic-system")
            .arg("annotate")
            .arg(&toolbox)
            .args(["--from", "text", "--json"])
            .arg(&record)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        let body = requests[0].json().unwrap();
        assert_eq!(body["state"], state, "{charge:?}");
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);
    }
}

#[test]
fn an_unreadable_file_is_ignored_with_one_warning() {
    // A folder where the file should be, and a configuration path too long to open.
    let server = Loopback::noul(0.9).unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("folder");
    std::fs::create_dir_all(folder.join("thinkthen").join("config.json")).unwrap();
    for config_home in [folder, home.path().join("x".repeat(300))] {
        let output = decide(
            support::command()
                .env("XDG_CONFIG_HOME", &config_home)
                .env("THINKTHEN_URL", server.base())
                .env("THINKTHEN_API_KEY", "synthetic-system"),
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        assert_eq!(output.stdout, b"true\n");
        let lines: Vec<&str> = stderr.lines().collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        assert!(lines[0].starts_with("thinkthen: warning: ignoring "));
        assert!(lines[0].ends_with(": could not read the file"), "{stderr}");
    }
    assert_eq!(server.count(), 2);
}

#[test]
fn the_shared_address_setting_leaves_a_named_backend_and_its_key_alone() {
    let named = Loopback::noul(0.9).unwrap();
    let elsewhere = Loopback::noul(0.1).unwrap();
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join("thinkthen");
    std::fs::create_dir_all(&directory).unwrap();
    let route = json!({"format": "systemone", "address": named.base(),
                       "model": "triage-model", "key_variable": "TRIAGE_KEY"});
    std::fs::write(
        directory.join("config.json"),
        json!({"backends": {"triage": route}}).to_string(),
    )
    .unwrap();
    let output = decide(
        support::command()
            .env("XDG_CONFIG_HOME", home.path())
            .env("THINKTHEN_BACKEND_URL", elsewhere.base())
            .env("TRIAGE_KEY", "synthetic-triage")
            .env("THINKTHEN_BACKEND", "triage"),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\n");
    assert_eq!(elsewhere.count(), 0);
    let requests = named.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].header("authorization") == Some("Bearer synthetic-triage"));
}
