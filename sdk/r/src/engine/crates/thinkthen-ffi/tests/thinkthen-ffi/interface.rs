#![cfg(test)]
//! A compiled C program gets each answer in one call and keeps only kept records.
use crate::support;
use loopback::{KEY, Loopback, Reply};
use serde_json::{Value, json};

fn program(mode: &str, server: Option<&Loopback>) -> String {
    let mut command = support::command("thinkthen-interface");
    command.arg(mode);
    // The program opens its client with no settings, so the environment picks the backend.
    match server {
        Some(server) => command
            .env("THINKTHEN_BACKEND", "systemone")
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", KEY),
        None => command.env("THINKTHEN_BACKEND", "stub"),
    };
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn case(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/typed")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The one compiled C program that drives the general call through the shared library.
#[test]
fn a_general_call_gives_one_result_as_json_and_then_its_end() {
    let output = program("general", None);
    let lines: Vec<_> = output.lines().collect();
    let row = lines[0].strip_prefix("general rc=0 ").unwrap();
    let row: Value = serde_json::from_str(row).unwrap();
    assert_eq!(
        (&row["function"], &row["position"], &row["status"]),
        (&json!("decide"), &json!(1), &json!("answered"))
    );
    assert_eq!(lines[1..], ["general end rc=1"]);
}

#[test]
fn decide_answers_in_one_call_and_refuses_blank_text_on_the_stub() {
    let output = program("decide", None);
    let lines: Vec<_> = output.lines().collect();
    assert!(lines[0] == "decide rc=0 answer=1" || lines[0] == "decide rc=0 answer=0");
    assert_eq!(lines[1], "blank rc=-2005 code=2005 answer=1");
    assert_eq!(lines[2], "invalid rc=-1012 code=1012 answer=1");
}

#[test]
fn decide_writes_the_backend_answer_and_never_sends_blank_text() {
    let server = Loopback::noul(0.9).unwrap();
    assert_eq!(
        program("decide", Some(&server)),
        "decide rc=0 answer=1\nblank rc=-2005 code=2005 answer=1\ninvalid rc=-1012 code=1012 answer=1\n"
    );
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn filter_gives_kept_records_before_its_aggregate_and_failed_rows() {
    let server = Loopback::case(&case("filter-rows")).unwrap();
    assert_eq!(
        program("filter", Some(&server)),
        "rc=0 position=1 text=refund\nfailed rc=-2002\nrc=-2002 position=4 text=\nrc=-2005 position=5 text=   \n"
    );
}

#[test]
fn answer_meanings_and_descriptions_reach_the_backend_and_unknown_names_are_refused() {
    let server = Loopback::case(&json!({"replies":[
        {"contains":"A refund","distribution":{"billing":0.9,"shipping":0.1}},
        {"probability":0.9}
    ]}))
    .unwrap();
    assert_eq!(
        program("meanings", Some(&server)),
        "unknown rc=-1002\nchoose yes rc=-1002\nready rc=0 answer=1\nteam rc=0 answer=\"billing\"\n"
    );
    let sent: String = server
        .requests()
        .iter()
        .map(|request| request.json().unwrap().to_string())
        .collect();
    for meaning in ["ready to ship", "still failing", "charges and refunds"] {
        assert!(sent.contains(meaning), "{meaning} was not sent");
    }
}

#[test]
fn client_settings_keep_environment_addresses_with_their_provider() {
    for backend in ["systemone", "openai"] {
        for explicit_backend in [false, true] {
            for explicit_url in [false, true] {
                let system = Loopback::noul(0.9).unwrap();
                let openai = Loopback::start(|_| {
                    Reply::json(
                        200,
                        &json!({"answers":[{"type":"predicate","probability":0.9}]}),
                    )
                })
                .unwrap();
                let (server, other) = if backend == "systemone" {
                    (&system, &openai)
                } else {
                    (&openai, &system)
                };
                let mut settings = json!({});
                if explicit_backend {
                    settings["backend"] = backend.into();
                }
                if explicit_url {
                    settings["url"] = server.base().into();
                }
                let output = support::command("thinkthen-interface")
                    .args(["decide", &settings.to_string()])
                    .env(
                        "THINKTHEN_BACKEND",
                        if explicit_backend { "unknown" } else { backend },
                    )
                    .env("THINKTHEN_API_KEY", "synthetic-system")
                    .env("OPENAI_API_KEY", "synthetic-openai")
                    .env(
                        "THINKTHEN_URL",
                        if explicit_url {
                            other.base()
                        } else {
                            system.base()
                        },
                    )
                    .env(
                        "OPENAI_BASE_URL",
                        if explicit_url {
                            other.base()
                        } else {
                            openai.base()
                        },
                    )
                    .output()
                    .unwrap();
                assert_eq!(other.count(), 0);
                assert!(output.status.success());
                assert!(output.stdout.starts_with(b"decide rc=0 answer=1\n"));
                assert!(output.stderr.is_empty());
                let requests = server.requests();
                assert_eq!(requests.len(), 1);
                let key = if backend == "systemone" {
                    "synthetic-system"
                } else {
                    "synthetic-openai"
                };
                assert!(
                    requests[0].header("authorization") == Some(format!("Bearer {key}").as_str())
                );
            }
        }
    }
}
