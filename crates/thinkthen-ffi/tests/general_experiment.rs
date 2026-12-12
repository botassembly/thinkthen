#![cfg(test)]
#![allow(unsafe_code, reason = "drive the general call through its C functions")]
//! Online experiments through the C general call, on a client with priced backends and
//! another call open. This file is its own program because it points the process's
//! configuration folder at its own, which names those backends and their prices.

use loopback::{Loopback, Reply};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};
use thinkthen_ffi::*;

const MAIN: &str = "Is the parcel ready to ship?";
/// The label identity of the main question's meaning, as the review sheet writes it.
const LABEL_IDENTITY: &str = "412d339ee3dcd74240cb3957a0c0813c09048b3387624d020454c8035678cb2c";
/// Longer than anything here takes on a slow build machine: a wait this long is stuck.
const STUCK: Duration = Duration::from_secs(120);

/// The JSON a buffer holds; the buffer is freed.
fn take(buffer: &mut Buffer) -> Value {
    // SAFETY: the library wrote len readable bytes at data.
    let value =
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) })
            .unwrap();
    // SAFETY: the buffer is the library's and is read no more.
    unsafe { thinkthen_buffer_free(buffer) };
    value
}

fn open(client: *const ClientHandle, request: &Value) -> *mut GeneralHandle {
    let request = request.to_string();
    let (mut call, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: client is live; counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_open(
            client,
            request.as_ptr(),
            request.len(),
            &mut call,
            &mut error,
        )
    };
    assert_eq!(status, THINKTHEN_OK, "{}", take(&mut error));
    call
}

/// One read that waits at most `limit` milliseconds: a result, the end, an error, or
/// `Err(Null)` when nothing came in time.
fn next_within(call: *mut GeneralHandle, limit: u32) -> Result<Option<Value>, Value> {
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next_within(call, limit, &mut result, &mut error) };
    match status {
        THINKTHEN_OK => Ok(Some(take(&mut result))),
        THINKTHEN_END => Ok(None),
        THINKTHEN_PENDING => Err(Value::Null),
        status => {
            assert!(status < 0, "{status}");
            Err(take(&mut error))
        }
    }
}

/// The call's next result, its end or its error, in short timed reads; nothing by
/// [`STUCK`] fails the test, since an experiment that waits for itself never ends.
fn next(call: *mut GeneralHandle) -> Result<Option<Value>, Value> {
    let deadline = Instant::now() + STUCK;
    loop {
        match next_within(call, 50) {
            Err(Value::Null) => assert!(Instant::now() < deadline, "nothing came in {STUCK:?}"),
            read => return read,
        }
    }
}

/// One experiment step's report through the general call, which then ends.
fn experiment(client: *const ClientHandle, spec: &Path) -> Value {
    let call = open(
        client,
        &json!({"operation": "experiment", "action": "run", "spec": spec}),
    );
    let report = next(call).unwrap().unwrap();
    assert_eq!(next(call), Ok(None));
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    report
}

/// The client's totals through the general call; settled, they wait for its calls to end.
fn usage(client: *const ClientHandle, settled: bool) -> Value {
    let call = open(client, &json!({"operation": "usage", "settled": settled}));
    let totals = next(call).unwrap().unwrap();
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    totals
}

/// The process's configuration folder is one test's at a time: each holds this from its
/// start, before it starts a thread, until it ends.
static CONFIG: Mutex<()> = Mutex::new(());

/// One test's folder, with forty parcels whose even ones are ready, their labels, and the
/// configuration the process reads; it is removed when the test ends.
struct Folder {
    path: PathBuf,
    _config: MutexGuard<'static, ()>,
}

impl Folder {
    fn new(name: &str) -> Self {
        let config = CONFIG.lock().unwrap_or_else(PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("thinkthen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("config/thinkthen")).unwrap();
        // Only the even parcels' text says "cleared".
        let records = (1..=40)
            .map(|id| {
                let status = if id % 2 == 0 { "cleared" } else { "waiting" };
                format!(
                    "{}\n",
                    json!({"id": id, "text": format!("Parcel {id}: status {status}")})
                )
            })
            .collect::<String>();
        std::fs::write(path.join("records.jsonl"), records).unwrap();
        let labels = (1..=40)
            .map(|id| {
                let label = json!({"case_id": id, "question_identity": LABEL_IDENTITY,
                    "gold": id % 2 == 0});
                format!("{label}\n")
            })
            .collect::<String>();
        std::fs::write(path.join("labels.jsonl"), labels).unwrap();
        // SAFETY: the lock held keeps any other test from running, and this one has started
        // no thread yet.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", path.join("config"));
            std::env::set_var("LOCAL_SERVICE_KEY", "synthetic-local");
        }
        Self {
            path,
            _config: config,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Name `backends`, each read with the local key, as the process's configuration.
    fn configure(&self, backends: &Value) {
        let config = json!({"backends": backends});
        std::fs::write(
            self.path("config/thinkthen/config.json"),
            config.to_string(),
        )
        .unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A client on configured backend `backend`, eight records a request and no retries.
fn client(backend: &str) -> *mut ClientHandle {
    let options = json!({"settings": {"backend": backend, "batch": 8,
        "retry": {"max_retries": 0}}, "language": "c", "offsets": "utf8"})
    .to_string();
    let (mut client, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_client_open(options.as_ptr(), options.len(), &mut client, &mut error)
    };
    assert_eq!(status, THINKTHEN_OK, "{}", take(&mut error));
    client
}

/// The client's settled totals, which a layer reads as it closes, and its free both return.
fn close(client: *mut ClientHandle) {
    assert_eq!(usage(client, true)["active_calls"], 0);
    let (freed, done) = mpsc::channel();
    let address = client as usize;
    std::thread::spawn(move || {
        // SAFETY: every use of the client has returned.
        unsafe { thinkthen_client_free(address as *mut ClientHandle) };
        let _ = freed.send(());
    });
    done.recv_timeout(STUCK).unwrap();
}

/// A reply to every question in `request`, yes with probability `p` of its text, billing
/// eight input tokens.
fn reply(request: &loopback::Request, p: impl Fn(&str) -> f64) -> Reply {
    let body = request.json().unwrap();
    let answers = body["questions"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, question)| {
            let text = question["instructions"].as_str().unwrap();
            (name.clone(), json!({"type": "noul", "noul": p(text)}))
        })
        .collect::<serde_json::Map<_, _>>();
    Reply::json(
        200,
        &json!({"model": body["model"], "answers": answers,
                "usage": {"input_tokens": 8, "output_tokens": 4}}),
    )
}

/// The texts of the questions in `request`.
fn texts(request: &loopback::Request) -> Vec<String> {
    request.json().unwrap()["questions"]
        .as_object()
        .unwrap()
        .values()
        .map(|question| question["instructions"].as_str().unwrap().to_owned())
        .collect()
}

/// The backend holds each request whose questions mention `word` until the test drops the
/// gate, saying when one arrives.
struct Hold {
    word: &'static str,
    arrived: mpsc::Sender<()>,
    gate: Mutex<mpsc::Receiver<()>>,
}

impl Hold {
    fn on(word: &'static str) -> (Self, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (arrived, arrivals) = mpsc::channel();
        let (gate, opened) = mpsc::channel();
        let hold = Self {
            word,
            arrived,
            gate: Mutex::new(opened),
        };
        (hold, arrivals, gate)
    }

    fn wait(&self, texts: &[String]) {
        if texts.iter().any(|text| text.contains(self.word)) {
            let _ = self.arrived.send(());
            // Nothing is sent on the gate: dropping it lets every held request through.
            let _ = self.gate.lock().unwrap().recv();
        }
    }
}

/// Another call on the client, which stays open while the backend holds its request about
/// "blue" until the test drops the gate.
fn other(client: *const ClientHandle, arrivals: &mpsc::Receiver<()>) -> *mut GeneralHandle {
    let other = open(
        client,
        &json!({"operation": "ask", "records": ["Parcel 0: status waiting"],
            "question": {"function": "decide", "question": "Is the parcel blue?"}}),
    );
    // SAFETY: the call is live until the test frees it.
    unsafe { thinkthen_general_end_input(other) };
    assert_eq!(next_within(other, 0), Err(Value::Null));
    arrivals.recv_timeout(STUCK).unwrap();
    other
}

/// The other call answers once its request is let through, and is freed.
fn answered(other: *mut GeneralHandle) {
    assert_eq!(next(other).unwrap().unwrap()["status"], "answered");
    assert_eq!(next(other), Ok(None));
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(other) };
}

#[test]
fn an_online_experiment_reports_only_its_own_priced_requests_and_its_client_closes() {
    let folder = Folder::new("experiment");
    let (blue, blue_arrivals, blue_gate) = Hold::on("blue");
    let (label, label_arrivals, label_gate) = Hold::on("label");
    // The check question reads the planted word.
    let server = Loopback::start(move |request| {
        let texts = texts(request);
        blue.wait(&texts);
        label.wait(&texts);
        reply(request, |text| {
            if !text.contains("final check") {
                0.5
            } else if text.contains("cleared") {
                0.9
            } else {
                0.1
            }
        })
    })
    .unwrap();
    // Declared after the server, so a failing test lets the held requests through before the
    // server waits for them as it is dropped.
    let (blue_gate, label_gate) = (blue_gate, label_gate);
    folder.configure(&json!({"local": {
        "format": "systemone", "address": server.base(), "model": "parcel-model-1",
        "key_variable": "LOCAL_SERVICE_KEY", "price_per_call": 0.25,
    }}));
    let spec = folder.path("spec.json");
    let mut questions = json!({
        "ready": {"function": "decide", "question": MAIN},
        "checked": {"function": "decide", "question": "Was the final check completed?"},
    });
    let write_spec = |questions: &Value| {
        let held_out = (33..=40).collect::<Vec<_>>();
        let document = json!({"main": "ready", "questions": questions, "field": "/text",
            "records": "records.jsonl", "labels": "labels.jsonl",
            "split": {"held_out": held_out}, "eval": "audit"});
        std::fs::write(&spec, document.to_string()).unwrap();
    };
    write_spec(&questions);
    let client = client("local");
    let other = other(client, &blue_arrivals);
    let before = server.count();

    // The run asks the 32 training and check records in four requests of eight, and its report
    // counts and prices those alone: not the other call's, and not its own call on the client.
    let run = experiment(client, &spec);
    let asked = server.count() - before;
    assert_eq!(asked, 4);
    assert_eq!((&run["asked"], &run["reused"]), (&json!(32), &json!(0)));
    assert_eq!(run["usage"]["attempts"], asked);
    assert_eq!(run["usage"]["input_tokens"]["reported"], 8 * asked);
    assert_eq!(run["usage"]["active_calls"], 0);
    assert_eq!(run["cost"], 1.0);
    assert_eq!(run["fit"]["scored_part"], "check", "{run}");
    // The client still counts every request, the other call's held one among them.
    assert_eq!(usage(client, false)["attempts"], server.count());

    // A second run reuses the saved answers and asks nothing.
    let again = experiment(client, &spec);
    assert_eq!((&again["asked"], &again["reused"]), (&json!(0), &json!(32)));
    assert_eq!(again["usage"]["attempts"], 0);
    assert_eq!(again["cost"], 0.0);
    assert_eq!(server.count(), before + asked);

    // A run cancelled while the backend holds its request ends cancelled.
    questions["label"] = json!({"function": "decide", "question": "Is there a label?"});
    write_spec(&questions);
    let call = open(
        client,
        &json!({"operation": "experiment", "action": "run", "spec": spec}),
    );
    assert_eq!(next_within(call, 0), Err(Value::Null));
    label_arrivals.recv_timeout(STUCK).unwrap();
    // SAFETY: this thread drives the live call; cancel may run on any thread.
    unsafe { thinkthen_general_cancel(call) };
    assert_eq!(next(call).unwrap_err()["code"], "local.cancelled");
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };

    drop(blue_gate);
    answered(other);
    close(client);
    drop(label_gate);
}

#[test]
fn a_routed_experiment_reports_only_its_candidates_priced_requests_and_its_client_closes() {
    let folder = Folder::new("route");
    let (blue, blue_arrivals, blue_gate) = Hold::on("blue");
    // The cheap candidate is unsure of every parcel; the strong one reads the planted word.
    let cheap = Loopback::start(move |request| {
        blue.wait(&texts(request));
        reply(request, |_| 0.5)
    })
    .unwrap();
    let strong = Loopback::start(|request| {
        reply(
            request,
            |text| if text.contains("cleared") { 0.9 } else { 0.1 },
        )
    })
    .unwrap();
    let blue_gate = blue_gate;
    let backend = |server: &Loopback, model: &str, price: f64| {
        json!({"format": "systemone", "address": server.base(), "model": model,
            "key_variable": "LOCAL_SERVICE_KEY", "price_per_call": price})
    };
    folder.configure(&json!({
        "cheap": backend(&cheap, "cheap-1", 0.25),
        "strong": backend(&strong, "strong-1", 0.5),
    }));
    let spec = folder.path("route.json");
    let route = json!({"question": {"function": "decide", "question": MAIN},
        "candidates": ["cheap", "strong"], "policy": "cascade"});
    let document = json!({"route": route, "field": "/text", "records": "records.jsonl",
        "labels": "labels.jsonl", "split": {"held_out": (33..=40).collect::<Vec<_>>()}});
    std::fs::write(&spec, document.to_string()).unwrap();
    let client = client("cheap");
    let other = other(client, &blue_arrivals);
    let before = (cheap.count(), strong.count());

    // The step asks the 32 training and check records in four requests of eight on each
    // candidate, and its report counts and prices those alone, not the other call's.
    let run = experiment(client, &spec);
    let asked = (cheap.count() - before.0, strong.count() - before.1);
    assert_eq!(asked, (4, 4));
    assert_eq!(run["usage"]["attempts"], 8, "{run}");
    assert_eq!(run["usage"]["input_tokens"]["reported"], 8 * 8);
    assert_eq!(run["usage"]["active_calls"], 0);
    assert_eq!(run["cost"], 4.0 * 0.25 + 4.0 * 0.5);
    assert_eq!(run["fit"]["policy"], "cascade");
    assert_eq!(run["fit"]["scored_part"], "check");
    // The client still counts every request, the other call's held one among them.
    assert_eq!(
        usage(client, false)["attempts"],
        cheap.count() + strong.count()
    );

    drop(blue_gate);
    answered(other);
    close(client);
}
