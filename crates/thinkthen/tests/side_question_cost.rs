#![cfg(test)]
//! Side questions cost close to what the extra questions require: a record's
//! text goes once per record when that is cheaper than quoting it in every
//! question, counting the backend's charge for each request.

#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

use loopback::{KEY, Loopback, Reply, Request};
use serde_json::{Value, json};
use thinkthen::{Annotate, Batch, Decide, Engine, Key, Record, Settings};

const EXAMPLE: &str = "../../site/examples/side-questions-civic";
/// Jev's billing as the 0875 check in the ledger measured it: about one input
/// token per four request bytes, plus about 260 input tokens per request.
const BYTES_PER_TOKEN: usize = 4;
const REQUEST_TOKENS: usize = 260;
/// Jev's price per input token, as the ledger records it.
const PRICE: f64 = 0.042e-6;

fn example(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(EXAMPLE)
            .join(name),
    )
    .unwrap()
}

/// The cookbook's last question list: its main question and four side questions.
fn round_four() -> Value {
    serde_json::from_str(&example("round-4.json")).unwrap()
}

fn plain() -> Decide {
    Decide::new(
        round_four()["questions"]["supports"]["question"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}

fn side_questions(extra: Option<&str>) -> Annotate {
    let mut questions = round_four()["questions"].clone();
    if let Some(extra) = extra {
        questions["extra"] = json!({"function": "decide", "question": extra});
    }
    serde_json::from_value(json!({ "questions": questions })).unwrap()
}

/// The cookbook statements outside the held-out part, in file order.
fn statements() -> Vec<String> {
    let held: Vec<u64> = serde_json::from_str(&example("held-out.json")).unwrap();
    example("statements.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|statement| !held.contains(&statement["id"].as_u64().unwrap()))
        .map(|statement| statement["text"].as_str().unwrap().to_owned())
        .collect()
}

fn server() -> Loopback {
    Loopback::answering(|_| json!({"type": "noul", "noul": 0.6})).unwrap()
}

fn engine(server: &Loopback, batch: u64) -> Engine {
    Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .batch(Batch::try_from(batch).unwrap())
        .engine(|_| None)
        .unwrap()
}

/// Every request sent while `ask` answers `texts` at `batch` records per request.
fn asked(
    texts: &[String],
    batch: u64,
    ask: impl FnOnce(&Engine, Vec<Record>) -> Vec<Value>,
) -> Vec<Request> {
    let server = server();
    let rows = ask(
        &engine(&server, batch),
        texts.iter().map(Record::text).collect(),
    );
    assert_eq!(rows.len(), texts.len());
    assert!(
        rows.iter().all(|row| row["status"] == "answered"),
        "{rows:?}"
    );
    server.requests()
}

macro_rules! rows {
    ($question:expr) => {
        |engine: &Engine, records: Vec<Record>| {
            engine
                .rows(&$question, records)
                .unwrap()
                .map(|row| serde_json::to_value(row.unwrap()).unwrap())
                .collect()
        }
    };
}

fn bytes(requests: &[Request]) -> usize {
    requests.iter().map(|request| request.body.len()).sum()
}

/// The input tokens Jev would bill for these requests.
fn tokens(requests: &[Request]) -> usize {
    requests
        .iter()
        .map(|request| request.body.len() / BYTES_PER_TOKEN + REQUEST_TOKENS)
        .sum()
}

#[test]
#[expect(clippy::print_stderr, reason = "the test reports the cost it measures")]
fn one_record_with_five_side_questions_sends_its_text_once() {
    let text = vec![
        statements()
            .into_iter()
            .find(|text| text.len() > 500)
            .unwrap(),
    ];
    let plain = asked(&text, 20, rows!(plain()));
    let side = asked(
        &text,
        20,
        rows!(side_questions(Some(
            "Does the statement name a drug or a treatment?"
        ))),
    );
    assert_eq!((plain.len(), side.len()), (1, 1));
    let body = side[0].json().unwrap();
    assert_eq!(body["state"], text[0]);
    assert_eq!(body["questions"].as_object().unwrap().len(), 6);
    let multiple = bytes(&side) as f64 / bytes(&plain) as f64;
    eprintln!("one record, six questions: {multiple:.2}x the plain request's bytes");
    assert!(multiple < 3.0, "{multiple:.2}x the plain request's bytes");
}

#[test]
fn short_records_keep_quoting_their_text_in_one_request() {
    let texts = (0..20)
        .map(|i| format!("Case {i}: no difference."))
        .collect::<Vec<_>>();
    let side = asked(&texts, 20, rows!(side_questions(None)));
    assert_eq!(side.len(), 1);
    let body = side[0].json().unwrap();
    assert_eq!(body["questions"].as_object().unwrap().len(), 100);
    assert_eq!(
        body["state"],
        "Each question quotes the text it asks about."
    );
}

#[test]
#[expect(clippy::print_stderr, reason = "the test reports the cost it measures")]
fn cookbook_side_questions_cost_about_three_times_the_plain_question() {
    let texts = statements();
    assert_eq!(texts.len(), 180);
    let plain = asked(&texts, 20, rows!(plain()));
    let side = asked(&texts, 20, rows!(side_questions(None)));
    let per_thousand = |requests: &[Request]| tokens(requests) as f64 * PRICE * 1000.0 / 180.0;
    let multiple = tokens(&side) as f64 / tokens(&plain) as f64;
    eprintln!(
        "cookbook, 180 statements at batch 20: plain {} requests, {} bytes, {} tokens, ${:.4} per 1,000; side questions {} requests, {} bytes, {} tokens, ${:.4} per 1,000; {multiple:.2}x",
        plain.len(),
        bytes(&plain),
        tokens(&plain),
        per_thousand(&plain),
        side.len(),
        bytes(&side),
        tokens(&side),
        per_thousand(&side),
    );
    assert!(multiple < 3.5, "{multiple:.2}x the plain question's tokens");
}

#[test]
fn records_split_between_packings_keep_their_own_answers_in_order() {
    let long = format!("{} MARK", "Ship it now. ".repeat(200));
    let texts = [
        "A short note.".to_owned(),
        long.clone(),
        "Another short note.".to_owned(),
        long.replace("MARK", "PLAIN"),
    ];
    // Yes only for questions about the text that holds the marker, wherever it is.
    let server = Loopback::start(|request| {
        let body = request.json().unwrap();
        let state = body["state"].as_str().unwrap().to_owned();
        let answers: serde_json::Map<String, Value> = body["questions"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, question)| {
                let marked = state.contains("MARK") || question.to_string().contains("MARK");
                let noul = if marked { 0.9 } else { 0.1 };
                (name.clone(), json!({"type": "noul", "noul": noul}))
            })
            .collect();
        Reply::json(200, &json!({"answers": answers}))
    })
    .unwrap();
    let rows: Vec<Value> = rows!(side_questions(None))(
        &engine(&server, 20),
        texts.iter().map(Record::text).collect(),
    );
    let states: Vec<Value> = server
        .requests()
        .iter()
        .map(|request| request.json().unwrap()["state"].clone())
        .collect();
    assert_eq!(states.len(), 3, "{states:?}");
    assert!(states.contains(&json!(long)), "{states:?}");
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["status"], "answered", "{row}");
        let answers = row["answer"].as_object().unwrap();
        assert_eq!(answers.len(), 5, "{row}");
        for (name, answer) in answers {
            assert_eq!(answer["answer"], index == 1, "row {index} {name}: {row}");
        }
    }
}
