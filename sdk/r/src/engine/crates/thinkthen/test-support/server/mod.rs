//! A loopback backend for tests. It answers each request by a rule the test
//! passes in and records every request it receives.
#![allow(
    clippy::disallowed_methods,
    reason = "This shared fixture owns test listeners and their lifetime."
)]

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};
#[cfg(not(target_os = "macos"))]
use socket2::{Domain, Protocol, Socket, Type};

/// The API key tests send. Output must never show it.
pub const KEY: &str = "sk-test-0123456789";

/// Bind an owned loopback listener on an available local port.
///
/// # Errors
/// Returns the operating system's listener setup error.
pub fn listener() -> std::io::Result<TcpListener> {
    TcpListener::bind("127.0.0.1:0")
}

/// An unavailable backend: every connection to it fails at once.
///
/// Linux refuses a connection to a bound port that does not listen, so the
/// port stays reserved until this is dropped. Darwin keeps such a port silent
/// until the client's attempt times out, so there a server resets each
/// connection as soon as its request arrives.
#[derive(Debug)]
pub struct UnavailableBackend {
    #[cfg(not(target_os = "macos"))]
    _reservation: Socket,
    #[cfg(target_os = "macos")]
    _resetting: Loopback,
    base: String,
}

impl UnavailableBackend {
    /// Reserve a loopback TCP port without listening for connections, or on
    /// Darwin start a server that resets each connection.
    ///
    /// # Errors
    ///
    /// When the socket cannot be created, bound or inspected.
    #[cfg(not(target_os = "macos"))]
    pub fn new() -> std::io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        let address = std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 0);
        socket.bind(&address.into())?;
        let address = socket.local_addr()?.as_socket_ipv4().ok_or_else(|| {
            std::io::Error::other("the reserved loopback socket has no IPv4 address")
        })?;
        Ok(Self {
            _reservation: socket,
            base: format!("http://{address}/v1"),
        })
    }

    /// Reserve a loopback TCP port without listening for connections, or on
    /// Darwin start a server that resets each connection.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    #[cfg(target_os = "macos")]
    pub fn new() -> std::io::Result<Self> {
        let (server, _, _) = Loopback::holding(HeldReply::Reset)?;
        Ok(Self {
            base: server.base().to_owned(),
            _resetting: server,
        })
    }

    /// The base URL whose connections fail while this fixture is held.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }
}

/// One request the server received.
#[derive(Debug, Clone)]
pub struct Request {
    /// The request path, such as `/v1/systemone`.
    pub path: String,
    /// Each header's name in lowercase, with its value.
    pub headers: Vec<(String, String)>,
    /// The body bytes.
    pub body: Vec<u8>,
}

impl Request {
    /// The value of the header `name`, given in lowercase.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(held, _)| held == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body read as JSON.
    ///
    /// # Errors
    ///
    /// When the body is not JSON.
    pub fn json(&self) -> serde_json::Result<serde_json::Value> {
        serde_json::from_slice(&self.body)
    }
}

/// The reply the server sends.
#[derive(Debug, Clone)]
pub struct Reply {
    /// The HTTP status.
    pub status: u16,
    /// The body bytes.
    pub body: Vec<u8>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) delay: Duration,
    pub(crate) announced_length: Option<usize>,
}

impl Reply {
    /// A reply with `status` and `value` as its JSON body.
    #[must_use]
    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            body: value.to_string().into_bytes(),
            headers: Vec::new(),
            delay: Duration::ZERO,
            announced_length: None,
        }
    }

    /// Add a response header to this reply.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// A redirect response to `location` with no body.
    #[must_use]
    pub fn redirect(status: u16, location: &str) -> Self {
        Self {
            status,
            body: Vec::new(),
            headers: vec![("location".to_owned(), location.to_owned())],
            delay: Duration::ZERO,
            announced_length: None,
        }
    }
}

type Rule = dyn Fn(&Request) -> Reply + Send + Sync;

type Chosen = dyn Fn(&Request) -> bool + Send + Sync;

/// What the server has seen, and the requests it holds back.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) seen: Vec<Request>,
    pub(crate) requests: usize,
    pub(crate) recording_limit: Option<usize>,
    delay: Option<(Duration, Arc<Chosen>)>,
    held: Option<Arc<held::Hold>>,
    keep_alive: bool,
    pub(crate) connections: usize,
}

impl fmt::Debug for State {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("State")
            .field("seen", &self.seen.len())
            .finish_non_exhaustive()
    }
}

/// A running loopback server. Dropping it closes sockets and joins its workers.
#[derive(Debug)]
pub struct Loopback {
    base: String,
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) owner: lifecycle::Owner,
}

impl Loopback {
    /// Start a server that answers each request with `rule`.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    pub fn start(
        rule: impl Fn(&Request) -> Reply + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = listener()?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let state = Arc::new(Mutex::new(State::default()));
        let rule: Arc<Rule> = Arc::new(rule);
        let owner = lifecycle::Owner::start(listener, Arc::clone(&state), rule)?;
        Ok(Self { base, state, owner })
    }

    /// Start a System One server that answers each wire question with `rule`.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    pub fn answering(
        rule: impl Fn(&Value) -> Value + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Self::start(move |request| {
            let body = request.json().unwrap_or_default();
            let answers: Map<String, Value> = body
                .get("questions")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, question)| (name.clone(), rule(question)))
                .collect();
            Reply::json(
                200,
                &json!({"model": body.get("model"), "answers": answers}),
            )
        })
    }

    /// Start a System One server that gives every yes or no question the probability `p`.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    pub fn noul(p: f64) -> std::io::Result<Self> {
        Self::answering(move |_| json!({"type": "noul", "noul": p}))
    }

    /// The base address to send to, such as `http://127.0.0.1:4000/v1`.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Start a System One server that says yes to any text starting with
    /// "refund" and no to any other.
    ///
    /// # Errors
    ///
    /// When no loopback port can be bound.
    pub fn refunds() -> std::io::Result<Self> {
        Self::answering(|question| {
            let yes = question["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("text is \"refund"));
            json!({"type": "noul", "noul": if yes { 0.9 } else { 0.1 }})
        })
    }

    /// Hold back by `by` the reply to each request that `chosen` picks.
    pub fn delay(&self, by: Duration, chosen: impl Fn(&Request) -> bool + Send + Sync + 'static) {
        lock(&self.state).delay = Some((by, Arc::new(chosen)));
    }

    /// Keep successful exchanges open so subsequent requests can reuse the socket.
    pub fn keep_alive(&self) {
        lock(&self.state).keep_alive = true;
    }

    /// How many TCP connections the server has accepted.
    #[must_use]
    pub fn connections(&self) -> usize {
        lock(&self.state).connections
    }

    /// Every request received so far, in arrival order.
    #[must_use]
    pub fn requests(&self) -> Vec<Request> {
        lock(&self.state).seen.clone()
    }

    /// How many requests arrived so far.
    #[must_use]
    pub fn count(&self) -> usize {
        lock(&self.state).requests
    }
}

pub(crate) fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn serve(stream: TcpStream, rule: &Rule, state: &Mutex<State>, stop: &lifecycle::Stop) {
    lock(state).connections += 1;
    while let Some(request) = read(&stream) {
        let (delay, held, keep_alive) = {
            let mut state = lock(state);
            state.requests += 1;
            if state
                .recording_limit
                .is_none_or(|limit| state.seen.len() < limit)
            {
                state.seen.push(request.clone());
            }
            (state.delay.clone(), state.held.clone(), state.keep_alive)
        };
        if let Some(held) = held
            && held.chosen(&request)
        {
            held.serve(stream);
            return;
        }
        if let Some((by, chosen)) = delay
            && chosen(&request)
            && stop.wait(by)
        {
            return;
        }
        let reply = rule(&request);
        if stop.wait(reply.delay) {
            return;
        }
        // A client that hung up needs no reply.
        if write(&stream, &reply, keep_alive).is_err() || !keep_alive {
            return;
        }
    }
}

fn read(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        path,
        headers,
        body,
    })
}

fn write(mut stream: &TcpStream, reply: &Reply, keep_alive: bool) -> std::io::Result<()> {
    if reply.status == 0 {
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 {} Reply\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: {}\r\n",
        reply.status,
        reply.announced_length.unwrap_or(reply.body.len()),
        if keep_alive { "keep-alive" } else { "close" }
    )?;
    for (name, value) in &reply.headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "\r\n")?;
    stream.write_all(&reply.body)?;
    stream.flush()
}

mod closed;
pub use closed::{CloseAt, ClosingPeer};

pub(crate) mod case;

/// Remove route metadata when an existing case asserts only function behavior.
/// Shared contract and construction cases retain complete source metadata.
#[must_use]
pub fn without_source(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(rows) = value.as_array_mut() {
        for row in rows {
            *row = without_source(row.take());
        }
    } else if value.get("status").is_some()
        && value
            .get("detail")
            .and_then(|detail| detail.get("source"))
            .is_some()
    {
        let probabilities = value
            .get_mut("detail")
            .and_then(|detail| detail.as_object_mut())
            .and_then(|detail| detail.remove("probabilities"));
        if let Some(probabilities) = probabilities
            && let Some(row) = value.as_object_mut()
        {
            row.insert("detail".to_owned(), probabilities);
        } else if let Some(row) = value.as_object_mut() {
            row.remove("detail");
        }
    }
    value
}

mod held;
pub use held::HeldReply;

mod tls;
pub use tls::invalid_tls_reply;

mod lifecycle;

#[path = "../../src/engine/limits.rs"]
mod engine_limits;

/// Scheduling bounds read from the production engine source, for adapter proofs.
#[must_use]
pub fn limits() -> serde_json::Value {
    serde_json::json!({"workers":engine_limits::WORKERS, "read_ahead_window":engine_limits::REORDER_WINDOW})
}

mod guide;
