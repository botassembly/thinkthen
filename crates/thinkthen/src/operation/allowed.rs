//! What a client's general calls may do, checked once before an operation acts.
use super::{Admitted, Kind, OPERATIONS, Operation, OperationCall, Reach};
use crate::core::{Hint, diagnostic};
use crate::{Code, Engine, Error, Language, OffsetUnit};
use std::num::NonZeroUsize;

/// What one client's calls may do: which operations they may run, whether a
/// request may ask to start a program, whether a call may ask backends other
/// than the one the client was opened with, and so whether it may run a fitted
/// route, and how many bytes a request may hold.
///
/// The default allows everything, as a program's own client should.
/// [`Allowed::serving`] is the limit for a host that runs other people's
/// requests, such as a database. A refused call fails with
/// `usage.not-allowed` before it reads a file, writes a file, starts a
/// program or sends a request. A request over the size limit, 64 MiB unless
/// [`Allowed::max_request_bytes`] sets another, fails with `usage.question`
/// before it is read.
///
/// ```
/// use thinkthen::{Allowed, Code, Language, OffsetUnit};
///
/// let allowed = Allowed::default().operations(["ask", "describe"])?;
/// let request = r#"{"operation": "experiment", "action": "run", "spec": "refund.json"}"#;
/// let refused = allowed
///     .call(request, || panic!("refused before any client"), Language::Rust, OffsetUnit::Utf8)
///     .unwrap_err();
/// assert_eq!(refused.code(), Code::UsageNotAllowed);
/// # Ok::<(), thinkthen::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct Allowed {
    /// The operations calls may run; `None` is every operation, including
    /// ones a later version adds.
    operations: Option<Vec<&'static str>>,
    shell: bool,
    other_backends: bool,
    /// The most bytes a request may hold.
    request_bytes: usize,
}

/// The most bytes a request may hold unless a client sets its own limit.
const REQUEST_BYTES: usize = 64 * 1024 * 1024;

impl Default for Allowed {
    fn default() -> Self {
        Self {
            operations: None,
            shell: true,
            other_backends: true,
            request_bytes: REQUEST_BYTES,
        }
    }
}

impl Allowed {
    /// What a host that runs other people's requests allows: only the
    /// operations that read no file a request names, write no file and start
    /// no program, and only the backend the client was opened with, so no
    /// fitted route.
    #[must_use]
    pub fn serving() -> Self {
        Self {
            operations: Some(
                OPERATIONS
                    .iter()
                    .filter(|operation| {
                        !operation.reach.contains(&Reach::Files)
                            && !operation.reach.contains(&Reach::Program)
                    })
                    .map(|operation| operation.name)
                    .collect(),
            ),
            shell: false,
            other_backends: false,
            request_bytes: REQUEST_BYTES,
        }
    }

    /// Allow only the operations `names` lists. An operation a later version
    /// adds is refused until its name is listed.
    /// # Errors
    /// Returns `usage.settings` for a name that is not an operation.
    pub fn operations<'a>(
        mut self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, Error> {
        let known = OPERATIONS
            .iter()
            .map(|operation| operation.name)
            .collect::<Vec<_>>();
        let mut allowed = Vec::new();
        for name in names {
            let operation = OPERATIONS
                .iter()
                .find(|operation| operation.name == name)
                .ok_or_else(|| {
                    Error::from_contract(
                        Code::UsageSettings,
                        diagnostic::unknown_option_value("operations", name, &known),
                    )
                })?;
            allowed.push(operation.name);
        }
        self.operations = Some(allowed);
        Ok(self)
    }

    /// Whether a request may set `allow_shell` to start an experiment's eval
    /// program. A client that forbids it refuses such a request outright.
    #[must_use]
    pub const fn shell(mut self, allowed: bool) -> Self {
        self.shell = allowed;
        self
    }

    /// Whether a call may ask configured backends other than the client's
    /// own. A client that forbids it reads no other backend's settings or key,
    /// and runs no `route`, since every fitted route asks two or more backends:
    /// `describe` leaves it out, and a route request is refused before it is read.
    #[must_use]
    pub const fn other_backends(mut self, allowed: bool) -> Self {
        self.other_backends = allowed;
        self
    }

    /// Lower or raise the most bytes a request may hold, 64 MiB unless set.
    /// A larger request is refused with `usage.question` before it is read.
    #[must_use]
    pub const fn max_request_bytes(mut self, bytes: NonZeroUsize) -> Self {
        self.request_bytes = bytes.get();
        self
    }

    /// Open a call as [`crate::call`] does, within these limits.
    /// # Errors
    /// As [`crate::call`], and `usage.not-allowed` for what these limits refuse.
    pub fn call(
        &self,
        request: &str,
        client: impl FnOnce() -> Result<Engine, Error>,
        language: Language,
        offsets: OffsetUnit,
    ) -> Result<OperationCall, Error> {
        self.sized(request)
            .and_then(|request| Admitted::from_json(request, self, None))
            .and_then(|admitted| admitted.open(self, client, language, offsets))
            .map_err(|error| error.for_language(language))
    }

    /// Open a call with no client, for an operation that needs no backend,
    /// such as `admit`, `describe` or `question`. The request may name the
    /// caller's `language`, from the list a client's options take, such as
    /// `"language": "r"`, so hints name that language's functions; without
    /// one they name C's. Spans count in UTF-8 bytes.
    /// # Errors
    /// As [`Allowed::call`], and `usage.abi` for an operation that needs a client.
    pub fn call_without_client(&self, request: &str) -> Result<OperationCall, Error> {
        let mut language = Language::C;
        let admitted = self
            .sized(request)
            .and_then(|request| Admitted::from_json(request, self, Some(&mut language)));
        admitted
            .and_then(|admitted| {
                admitted.open(
                    self,
                    || Err(crate::contract_driver::abi_error()),
                    language,
                    OffsetUnit::Utf8,
                )
            })
            .map_err(|error| error.for_language(language))
    }

    pub(super) fn runs(&self, operation: &Operation) -> bool {
        self.lists(operation)
            && (self.other_backends || !operation.reach.contains(&Reach::Backends))
    }

    fn lists(&self, operation: &Operation) -> bool {
        self.operations
            .as_ref()
            .is_none_or(|names| names.contains(&operation.name))
    }

    /// Refuse a request larger than these limits allow, before it is read, as
    /// [`Allowed::call`] does; a host that reads a request itself first checks it here.
    /// # Errors
    /// `usage.question` for a request larger than these limits allow.
    pub fn sized<'a>(&self, request: &'a str) -> Result<&'a str, Error> {
        if request.len() <= self.request_bytes {
            return Ok(request);
        }
        Err(self.oversized(&format!("{} bytes", request.len())))
    }

    /// The most bytes a request may hold, so a reader can stop one byte past it.
    #[cfg(feature = "command")]
    pub(crate) const fn request_bytes(&self) -> usize {
        self.request_bytes
    }

    /// The refusal of a request that `received` more bytes than these limits allow.
    pub(crate) fn oversized(&self, received: &str) -> Error {
        Error::from_contract(
            Code::UsageQuestion,
            diagnostic::requirement(
                "request",
                &format!("at most {} bytes", self.request_bytes),
                received,
            ),
        )
    }

    /// Refuse an operation these limits leave out, before its request is read.
    pub(super) fn admit(&self, operation: &Operation) -> Result<(), Error> {
        if self.runs(operation) {
            return Ok(());
        }
        if self.lists(operation) {
            // Listed, so refused because it asks other backends, as only a route does.
            return Err(Error::hinted(Code::UsageNotAllowed, Hint::Route, None));
        }
        Err(not_allowed(diagnostic::requirement(
            "operation",
            &format!(
                "an operation this client allows: {}",
                self.names().join(", ")
            ),
            operation.name,
        )))
    }

    /// Refuse a request that asks to start a program these limits forbid.
    pub(super) fn admit_request(&self, kind: &Kind) -> Result<(), Error> {
        match kind {
            Kind::Experiment(request) if request.allow_shell && !self.shell => {
                Err(not_allowed(diagnostic::requirement(
                    "allow_shell",
                    "false, as this client starts no program",
                    "true",
                )))
            }
            _ => Ok(()),
        }
    }

    /// The client's engine, kept to its own backend when other backends are refused.
    pub(super) fn engine(&self, engine: Engine) -> Engine {
        if self.other_backends {
            engine
        } else {
            engine.own_backend_only()
        }
    }

    pub(super) fn names(&self) -> Vec<&'static str> {
        OPERATIONS
            .iter()
            .filter(|operation| self.runs(operation))
            .map(|operation| operation.name)
            .collect()
    }
}

/// A refusal of what a client's [`Allowed`] leaves out.
pub(crate) fn not_allowed(message: String) -> Error {
    Error::from_contract(Code::UsageNotAllowed, message)
}
