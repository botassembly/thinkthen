#![cfg(test)]
//! A client's limits refuse an operation, a program or another backend
//! before the call reads a file, starts a program or sends a request.
use crate::loopback;
#[cfg(feature = "command")]
use crate::support;

use serde_json::{Value, json};
use thinkthen::{Allowed, Code, Error, Language, OffsetUnit, Settings, Step};

fn open(allowed: &Allowed, request: &Value) -> Result<thinkthen::OperationCall, Error> {
    allowed.call(
        &request.to_string(),
        || panic!("an offline or refused call asks for no client"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
}

/// An offline experiment step on a file that does not exist: a client that
/// may run it reads the file and fails on it, so a refusal shows it was not read.
fn missing_experiment(allow_shell: bool) -> (tempfile::TempDir, Value) {
    let directory = tempfile::tempdir().unwrap();
    let spec = directory.path().join("refund.json");
    let request = json!({"operation": "experiment", "action": "run", "spec": spec,
        "offline": true, "allow_shell": allow_shell});
    (directory, request)
}

#[test]
fn a_client_without_experiment_refuses_one_before_reading_its_file() {
    let (_directory, request) = missing_experiment(false);
    let read = open(&Allowed::default(), &request)
        .unwrap()
        .next_step()
        .unwrap_err();
    assert_eq!(read.code(), Code::LocalIo, "{read}");
    for allowed in [
        Allowed::default()
            .operations(["ask", "route", "audit", "describe"])
            .unwrap(),
        Allowed::serving(),
    ] {
        let refused = open(&allowed, &request).unwrap_err();
        assert_eq!(refused.code(), Code::UsageNotAllowed, "{refused}");
        assert!(refused.message().contains("experiment"), "{refused}");
        assert!(!refused.message().contains("refund.json"), "{refused}");
    }
}

#[test]
fn a_client_that_starts_no_program_refuses_allow_shell_outright() {
    let no_shell = Allowed::default().shell(false);
    let (_directory, asks) = missing_experiment(true);
    let refused = open(&no_shell, &asks).unwrap_err();
    assert_eq!(refused.code(), Code::UsageNotAllowed, "{refused}");
    assert!(refused.message().starts_with("allow_shell:"), "{refused}");
    // The same client still runs an experiment that does not ask, and the
    // default client lets a request ask.
    let (_other, plain) = missing_experiment(false);
    for (allowed, request) in [(&no_shell, &plain), (&Allowed::default(), &asks)] {
        let read = open(allowed, request).unwrap().next_step().unwrap_err();
        assert_eq!(read.code(), Code::LocalIo, "{read}");
    }
}

#[test]
fn describe_lists_only_what_the_client_may_run() {
    let names = |allowed: &Allowed| {
        let Step::Result(description) = open(allowed, &json!({"operation": "describe"}))
            .unwrap()
            .next_step()
            .unwrap()
        else {
            panic!("describe gives one result");
        };
        description["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|operation| operation["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&Allowed::default()),
        [
            "ask",
            "route",
            "experiment",
            "audit",
            "run",
            "diff",
            "usage",
            "toolbox",
            "question",
            "labels",
            "admit",
            "describe"
        ]
    );
    assert_eq!(
        names(&Allowed::serving()),
        [
            "ask", "route", "audit", "run", "diff", "usage", "toolbox", "question", "labels",
            "admit", "describe"
        ]
    );
    let two = Allowed::default().operations(["describe", "ask"]).unwrap();
    assert_eq!(names(&two), ["ask", "describe"]);
    let unknown = Allowed::default().operations(["ask", "fit"]).unwrap_err();
    assert_eq!(unknown.code(), Code::UsageSettings, "{unknown}");
}

#[cfg(feature = "command")]
const CHILD: &str = "THINKTHEN_TEST_ALLOWED_ROUTE";

#[cfg(feature = "command")]
/// A cascade from `first` to `second`: every record's probability, 0.5,
/// falls in the band, so each record is sent on to `second`.
fn route_request(first: (&str, &str), second: (&str, &str)) -> String {
    let rule = json!({"version": 1, "question": {"function": "decide", "question": "Urgent?"},
        "candidates": [{"backend": first.0, "model": first.1},
                       {"backend": second.0, "model": second.1}],
        "policy": "cascade", "low": 0.2, "high": 0.8});
    json!({"operation": "route", "rule": rule, "records": ["Order 7"]}).to_string()
}

#[cfg(feature = "command")]
/// In the child, as the parent says: route from `cheap` to `strong` on a client
/// kept to its own backend or on a program's own client, whose keys come from
/// the environment or, for `source`, from the client's own key source; or
/// route between its own backend twice on a kept client opened without the
/// configuration file, which must not look that backend up again.
fn route_in_child(mode: &str) {
    let (client, allowed, request) = match mode {
        "same" => {
            let base = std::env::var("THINKTHEN_TEST_CHEAP_BASE").unwrap();
            let engine = Settings::default()
                .with_backend(thinkthen::BackendName::SystemOne)
                .url(base)
                .api_key(thinkthen::Key::new(loopback::KEY).unwrap())
                .model("cheap-1")
                .engine(|_| None);
            let own = ("systemone", "cheap-1");
            (
                engine,
                Allowed::default().other_backends(false),
                route_request(own, own),
            )
        }
        "source" => (
            Settings::default()
                .with_backend_name("cheap")
                .and_then(|settings| {
                    settings.engine(|name| {
                        ["CHEAP_KEY", "STRONG_KEY"]
                            .contains(&name)
                            .then(|| loopback::KEY.to_owned())
                    })
                }),
            Allowed::default(),
            route_request(("cheap", "cheap-1"), ("strong", "strong-1")),
        ),
        _ => (
            Settings::default()
                .with_backend_name("cheap")
                .and_then(|settings| settings.engine(|name| std::env::var(name).ok())),
            if mode == "own" {
                Allowed::default().other_backends(false)
            } else {
                Allowed::default()
            },
            route_request(("cheap", "cheap-1"), ("strong", "strong-1")),
        ),
    };
    let mut call = allowed
        .call(&request, || client, Language::Rust, OffsetUnit::Utf8)
        .unwrap();
    let expected = match mode {
        "own" => {
            let refused = call.next_step().unwrap_err();
            assert_eq!(refused.code(), Code::UsageNotAllowed, "{refused}");
            assert!(refused.message().contains("strong"), "{refused}");
            return;
        }
        "same" => "systemone",
        _ => "strong",
    };
    let Step::Result(row) = call.next_step().unwrap() else {
        panic!("{mode}: a route gives a row");
    };
    assert_eq!(row["route"], expected, "{row}");
}

#[cfg(feature = "command")]
#[test]
fn a_client_kept_to_its_backend_sends_no_route_to_another() {
    if let Some(mode) = std::env::var_os(CHILD) {
        route_in_child(&mode.into_string().unwrap());
        return;
    }
    let cheap = loopback::Loopback::noul(0.5).unwrap();
    let strong = loopback::Loopback::noul(0.5).unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(".config/thinkthen");
    std::fs::create_dir_all(&folder).unwrap();
    let backend = |server: &loopback::Loopback, model: &str, key: &str| {
        json!({"format": "systemone", "address": server.base(), "model": model,
            "key_variable": key, "price_per_call": 0.001})
    };
    let config = json!({"backends": {
        "cheap": backend(&cheap, "cheap-1", "CHEAP_KEY"),
        "strong": backend(&strong, "strong-1", "STRONG_KEY"),
    }});
    std::fs::write(folder.join("config.json"), config.to_string()).unwrap();
    for (mode, sent) in [
        ("own", (0, 0)),
        ("same", (2, 0)),
        ("every", (3, 1)),
        ("source", (4, 2)),
    ] {
        let mut child = support::isolated(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "allowed_calls::a_client_kept_to_its_backend_sends_no_route_to_another",
            ])
            .env(CHILD, mode)
            .env("HOME", home.path())
            .env("CHEAP_KEY", loopback::KEY)
            .env("THINKTHEN_TEST_CHEAP_BASE", cheap.base());
        // A kept client gets no key for `strong`, so looking that backend up
        // at all would fail with usage.key-missing, not usage.not-allowed. A
        // client with its own key source routes with it, not the environment.
        if !matches!(mode, "own" | "source") {
            child.env("STRONG_KEY", loopback::KEY);
        }
        let output = child.output().unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{mode}: {report}");
        assert!(report.contains("1 passed"), "{mode}: {report}");
        assert_eq!((cheap.count(), strong.count()), sent, "{mode}");
    }
}
