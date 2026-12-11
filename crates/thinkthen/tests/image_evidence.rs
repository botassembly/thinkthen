#![cfg(test)]
//! Image records passed into the Rust engine.

#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

use loopback::{KEY, Loopback};
use serde_json::json;
use thinkthen::{Choose, Image, Key, OffsetUnit, Record, Request, Settings};

const PNG: &[u8] = include_bytes!("fixtures/red-square.png");

#[test]
fn choose_answers_about_a_typed_image_record() {
    let backend = Loopback::answering(
        |_| json!({"type": "choice", "probabilities": {"square": 0.96, "circle": 0.04}}),
    )
    .unwrap();
    let engine = Settings::default()
        .url(backend.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap();
    let choose = Choose::with_strings("Which shape is drawn?", ["square", "circle"]).unwrap();
    let image = Image::new(PNG).unwrap();
    let row = engine.run(&choose, Record::image(image)).unwrap();
    assert_eq!(row.answer().unwrap(), "square");
    let requests = backend.requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json().unwrap();
    let reference = body["state"].as_str().unwrap();
    assert_eq!(body["assets"][reference]["format"], "png");
}

#[test]
fn a_request_keeps_json_and_image_records_separate_in_order() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let backend = Loopback::start(|request| {
        let body = request.json().unwrap();
        let probability = if body.get("assets").is_some() {
            0.96
        } else {
            0.02
        };
        loopback::Reply::json(
            200,
            &json!({"answers":{"q1":{"type":"noul","noul":probability}}}),
        )
    })
    .unwrap();
    let engine = Settings::default()
        .url(backend.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap();
    let request = Request::from_json(
        &json!({
            "question": {"function": "decide", "question": "Is there a red square?"},
            "records": ["There is a blue circle."],
            "image_records": [STANDARD.encode(PNG)]
        })
        .to_string(),
    )
    .unwrap();
    let call = engine
        .open_request(&request, OffsetUnit::CodePoints)
        .unwrap();
    call.sender().close();
    let rows: Vec<_> = call
        .rows()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["answer"], false);
    assert_eq!(rows[1]["answer"], true);
    assert_eq!(backend.count(), 2);
    let requests = backend.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.header("typesafe-danger-zone-images") == Some("true"))
            .count(),
        1
    );
}
