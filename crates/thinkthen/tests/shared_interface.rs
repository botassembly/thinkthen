#![cfg(test)]
//! Shared admission refuses blank evidence before any paid request.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;
use loopback::{KEY, Loopback};
use serde_json::json;
use thinkthen::{BackendName, Key, Settings, questions::Decide, records::Record};

#[test]
fn omitted_backend_resolves_environment_before_credentials_and_explicit_selection_wins() {
    for settings in [Settings::default(), Settings::from_json("{}").unwrap()] {
        let engine = settings
            .engine(|name| {
                assert_eq!(name, "THINKTHEN_BACKEND", "stub read another setting");
                Some("stub".into())
            })
            .unwrap();
        assert_eq!(engine.resolved_settings().backend(), BackendName::Stub);
        assert_eq!(
            engine
                .run(&Decide::new("Ready?").unwrap(), Record::text("record"))
                .unwrap()
                .source()
                .backend(),
            BackendName::Stub
        );
        let error = settings
            .engine(|name| {
                assert_eq!(
                    name, "THINKTHEN_BACKEND",
                    "invalid backend read credentials"
                );
                Some("unknown-backend".into())
            })
            .unwrap_err();
        assert_eq!(error.code().as_str(), "usage.backend");
        let roundtrip = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            Settings::from_json(&roundtrip)
                .unwrap()
                .engine(|name| {
                    assert_eq!(name, "THINKTHEN_BACKEND");
                    Some("stub".into())
                })
                .unwrap()
                .resolved_settings()
                .backend(),
            BackendName::Stub
        );
    }
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| panic!("explicit stub read environment"))
        .unwrap();
    assert_eq!(
        Settings::default()
            .engine(|_| None)
            .unwrap_err()
            .code()
            .as_str(),
        "usage.key-missing"
    );
}

#[test]
fn omitted_backend_environment_selects_the_actual_remote_route() {
    let server = Loopback::start(|_| {
        loopback::Reply::json(
            200,
            &json!({"answers":[{"type":"predicate","name":null,"probability":0.9}]}),
        )
    })
    .unwrap();
    let engine = Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .batch(1_u64.try_into().unwrap())
        .engine(|name| {
            assert_eq!(
                name, "THINKTHEN_BACKEND",
                "direct synthetic key must avoid credential lookup"
            );
            Some("openai".into())
        })
        .unwrap();
    let row = engine
        .run(&Decide::new("Ready?").unwrap(), Record::text("record"))
        .unwrap();
    assert_eq!(row.source().backend(), BackendName::OpenAi);
    assert!(row.into_answer().unwrap());
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].path, "/v1/decisions");
}
