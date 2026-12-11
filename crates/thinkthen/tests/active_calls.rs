#![cfg(test)]
//! A call counts in its client's `active_calls` until its work has stopped, which can
//! be a moment after its last row or error; a settled usage read waits for that.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

use loopback::{KEY, Loopback, Reply};
use serde_json::json;
use thinkthen::{Code, Engine, Key, Language, OffsetUnit, Settings, Step};

/// Enough calls that a read that did not wait would show a call still counted.
const CALLS: usize = 20;

fn client(base: &str) -> Engine {
    Settings::default()
        .url(base)
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap()
}

/// Run one decide call to its end through the general call, then read the client's
/// settled usage: the call's error, if any, and the active calls.
fn ended(client: &Engine) -> (Option<Code>, u64) {
    let ask = json!({"operation": "ask", "records": ["Please refund my order."],
        "question": {"function": "decide", "question": "Refund?"}});
    let open = |request: &str| {
        let client = client.clone();
        thinkthen::call(request, || Ok(client), Language::Rust, OffsetUnit::Utf8).unwrap()
    };
    let mut call = open(&ask.to_string());
    call.end_input();
    let error = loop {
        match call.next_step() {
            Ok(Step::Result(_)) => {}
            Ok(Step::Finished) => break None,
            Err(error) => break Some(error.code()),
            Ok(step) => panic!("{step:?}"),
        }
    };
    let settled = r#"{"operation": "usage", "settled": true}"#;
    let Ok(Step::Result(totals)) = open(settled).next_step() else {
        panic!("usage gives one result");
    };
    (error, totals["active_calls"].as_u64().unwrap())
}

#[test]
fn a_settled_usage_read_after_the_last_row_or_error_counts_no_call() {
    let answering = Loopback::start(|_| {
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "noul", "noul": 0.9}}}),
        )
    })
    .unwrap();
    // A refused key fails the whole call, not its record.
    let refusing = Loopback::start(|_| Reply::json(401, &json!({}))).unwrap();
    let (answered, failing) = (client(answering.base()), client(refusing.base()));
    for _ in 0..CALLS {
        assert_eq!(ended(&answered), (None, 0));
        assert_eq!(ended(&failing), (Some(Code::BackendStatus), 0));
    }
}
