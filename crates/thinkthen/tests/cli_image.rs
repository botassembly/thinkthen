#![cfg(test)]
//! Image evidence through the command.
#![cfg(feature = "command")]

#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

mod support;

use std::process::Stdio;

use loopback::{KEY, Loopback};

const IMAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/red-square.png");

#[test]
fn decide_sends_image_evidence_as_a_system_one_asset() {
    let server = Loopback::noul(0.96).unwrap();
    let output = support::command()
        .args(["decide", "Is there a red square?", "--from", "image", IMAGE])
        .env("THINKTHEN_BASE_URL", server.base())
        .env("THINKTHEN_API_KEY", KEY)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\n");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.header("typesafe-danger-zone-images"), Some("true"));
    let body = request.json().unwrap();
    let reference = body["state"].as_str().unwrap();
    let assets = body["assets"].as_object().unwrap();
    assert_eq!(assets.len(), 1);
    let asset = &assets[reference];
    assert_eq!(asset["type"], "image");
    assert_eq!(asset["format"], "png");
    assert!(
        asset["data_base64"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
}

#[test]
fn image_evidence_accepts_a_url_without_sending_the_backend_key_to_it() {
    let png = include_bytes!("fixtures/red-square.png");
    let source = Loopback::start(move |_| {
        let mut reply = loopback::Reply::json(200, &serde_json::Value::Null);
        reply.body = png.to_vec();
        reply
    })
    .unwrap();
    let backend = Loopback::noul(0.96).unwrap();
    let url = format!("{}/image", source.base());
    let output = support::command()
        .args(["decide", "Is there a red square?", "--from", "image", &url])
        .env("THINKTHEN_BASE_URL", backend.base())
        .env("THINKTHEN_API_KEY", KEY)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let downloads = source.requests();
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].path, "/v1/image");
    assert!(downloads[0].header("authorization").is_none());
    let requests = backend.requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json().unwrap();
    let reference = body["state"].as_str().unwrap();
    let asset = body["assets"][reference]["data_base64"].as_str().unwrap();
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    assert_eq!(STANDARD.decode(asset).unwrap().as_slice(), png.as_slice());
}

#[test]
fn text_only_destinations_refuse_the_image_before_sending() {
    for (backend, model) in [("openai", "gpt-6-luna"), ("systemone", "text-only")] {
        let server = Loopback::noul(0.96).unwrap();
        let output = support::command()
            .args(["decide", "Is there a red square?", "--from", "image", IMAGE])
            .args([
                "--backend",
                backend,
                "--model",
                model,
                "--url",
                server.base(),
            ])
            .env("THINKTHEN_API_KEY", KEY)
            .env("OPENAI_API_KEY", KEY)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(6));
        assert_eq!(support::reported(&output), "record.invalid");
        assert!(String::from_utf8_lossy(&output.stderr).contains(backend));
        assert!(output.stdout.is_empty());
        assert_eq!(server.count(), 0);
    }
}

#[test]
fn tag_and_score_produce_their_usual_answers_for_images() {
    use serde_json::{Value, json};
    for (args, reply, answer) in [
        (
            &[
                "tag",
                "Which shape is drawn?",
                "--label",
                "square",
                "--label",
                "circle",
            ][..],
            json!({"answers":{"q1":{"type":"noul","noul":0.96},"q2":{"type":"noul","noul":0.05}}}),
            json!(["square"]),
        ),
        (
            &[
                "score",
                "How red is it?",
                "--level",
                "not red",
                "--level",
                "red",
            ][..],
            json!({"answers":{"q1":{"type":"score","probabilities":{"0":0.25,"1":0.75}}}}),
            json!(0.75),
        ),
    ] {
        let server = Loopback::start(move |_| loopback::Reply::json(200, &reply)).unwrap();
        let output = support::command()
            .args(args)
            .args(["--from", "image", IMAGE, "--json"])
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", KEY)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["answer"],
            answer
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].header("typesafe-danger-zone-images"),
            Some("true")
        );
    }
}

#[test]
fn configured_backends_say_whether_they_accept_images() {
    for (images, sent) in [(Some(true), 1), (None, 0), (Some(false), 0)] {
        let server = Loopback::noul(0.96).unwrap();
        let config_home = tempfile::tempdir().unwrap();
        let config = config_home.path().join("thinkthen");
        std::fs::create_dir(&config).unwrap();
        let mut route = serde_json::json!({
            "format": "systemone",
            "address": server.base(),
            "model": "jev-next-unlisted",
            "key_variable": "LOCAL_SERVICE_KEY"
        });
        if let Some(images) = images {
            route["images"] = images.into();
        }
        std::fs::write(
            config.join("config.json"),
            serde_json::json!({"backend": "local", "backends": {"local": route}}).to_string(),
        )
        .unwrap();
        let output = support::command()
            .args(["decide", "Is there a red square?", "--from", "image", IMAGE])
            .env("XDG_CONFIG_HOME", config_home.path())
            .env("LOCAL_SERVICE_KEY", KEY)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(server.count(), sent, "images: {images:?}");
        if sent == 1 {
            assert_eq!(output.stdout, b"true\n");
            let request = &server.requests()[0];
            assert_eq!(request.json().unwrap()["model"], "jev-next-unlisted");
            assert_eq!(request.header("typesafe-danger-zone-images"), Some("true"));
        } else {
            assert_eq!(support::reported(&output), "record.invalid");
            assert!(String::from_utf8_lossy(&output.stderr).contains("local"));
        }
    }
}
