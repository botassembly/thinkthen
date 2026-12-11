#![cfg(test)]
//! A call opened with no client, as a layer admits a request before it has
//! one, words its refusals for the language the request names.

use thinkthen::{BackendName, Code, Language, OffsetUnit, Settings, Step};

fn stub() -> Result<thinkthen::Engine, thinkthen::Error> {
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
}

/// A call opened with no client words its hints for the language the request
/// names, from the same list a client's options take; with a client, the
/// client's language words them and a request may not name another.
#[test]
fn a_call_with_no_client_words_hints_for_the_language_it_names() {
    let allowed = thinkthen::Allowed::default();
    let band = |language: &str| {
        format!(
            r#"{{"operation": "ask", {language} "question": {{"function": "filter",
            "question": "Ready?", "threshold": {{"low": 0.2, "high": 0.8}}}}}}"#
        )
    };
    let refused = |request: &str| allowed.call_without_client(request).unwrap_err();
    let r = refused(&band(r#""language": "r","#));
    assert_eq!(r.code(), Code::UsageThreshold);
    assert!(
        r.message().ends_with("use tt_decide(..., details = TRUE)"),
        "{r}"
    );
    let c = refused(&band(""));
    assert!(
        c.message()
            .ends_with("use thinkthen_call_open with a decide question"),
        "{c}"
    );
    assert_eq!(
        refused(&band(r#""language": "cobol","#)).code(),
        Code::UsageQuestion
    );
    let owned = thinkthen::call(
        &band(r#""language": "r","#),
        stub,
        Language::Go,
        OffsetUnit::Utf8,
    )
    .unwrap_err();
    assert_eq!(owned.code(), Code::UsageQuestion);
    assert!(owned.message().contains("language"), "{owned}");
    let mut describe = allowed
        .call_without_client(r#"{"operation": "describe", "language": "zig"}"#)
        .unwrap();
    assert!(matches!(describe.next_step(), Ok(Step::Result(_))));
}
