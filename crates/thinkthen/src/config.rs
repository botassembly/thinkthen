//! Process-owner configuration for local model clients.
use crate::backend::{BackendEntry, BackendTable};
use crate::core::{Adapter, Error, ErrorKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A configured price in US dollars.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackendPrice {
    /// Dollars per request.
    PerCall(f64),
    /// Dollars per input token and per output token.
    PerToken {
        /// Dollars per input token.
        input: f64,
        /// Dollars per output token.
        output: f64,
    },
}

impl BackendPrice {
    /// Dollars for observed usage: send attempts at a per-call price, or reported
    /// tokens at a per-token price. Unknown when any attempt lacks a token count.
    #[must_use]
    pub fn cost(self, usage: &crate::Usage) -> Option<f64> {
        (self.unpriced(usage) == 0)
            .then(|| self.priced(usage))
            .flatten()
            .filter(|dollars| dollars.is_finite())
    }

    /// Dollars for one finished attempt, or `None` when a per-token price lacks
    /// an admitted token count. May return `+INFINITY` if a large price and
    /// token count exceed finite floating-point range; the caller treats
    /// non-finite totals as overflow.
    pub(crate) fn attempt_cost(self, tokens: (Option<u64>, Option<u64>)) -> Option<f64> {
        match self {
            Self::PerCall(price) => Some(price),
            Self::PerToken { input, output } => {
                let (Some(input_tokens), Some(output_tokens)) = tokens else {
                    return None;
                };
                Some(input * (input_tokens as f64) + output * (output_tokens as f64))
            }
        }
    }

    /// Dollars between two readings of one client: the part its attempts
    /// priced, and whether every attempt between the readings was priced.
    pub(crate) fn between(
        self,
        before: &crate::Usage,
        after: &crate::Usage,
    ) -> Option<(f64, bool)> {
        Some((
            self.priced(after)? - self.priced(before)?,
            self.unpriced(after) == self.unpriced(before),
        ))
    }

    /// Dollars for the attempts that have a price.
    fn priced(self, usage: &crate::Usage) -> Option<f64> {
        match self {
            Self::PerCall(price) => Some(price * usage.attempts as f64),
            Self::PerToken { input, output } => Some(
                input * usage.input_tokens.reported? as f64
                    + output * usage.output_tokens.reported? as f64,
            ),
        }
    }

    /// Attempts a per-token price cannot price, because they lack a token count.
    const fn unpriced(self, usage: &crate::Usage) -> u64 {
        match self {
            Self::PerCall(_) => 0,
            Self::PerToken { .. } => {
                usage.input_tokens.unknown_attempts + usage.output_tokens.unknown_attempts
            }
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    backend: Option<String>,
    backends: BTreeMap<String, Route>,
    retry: Option<crate::Retry>,
}

/// A file definition; a built-in name's own route fills each field left out.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    format: Option<Adapter>,
    address: Option<String>,
    model: Option<String>,
    key_variable: Option<String>,
    price_per_call: Option<f64>,
    price_per_token: Option<f64>,
    price_per_input_token: Option<f64>,
    price_per_output_token: Option<f64>,
    images: Option<bool>,
    request_input_tokens: Option<usize>,
}

impl Route {
    fn admit(self, name: String, table: &BackendTable) -> Result<BackendEntry, Error> {
        if !identifier(&name, |byte| byte == b'-') || name == crate::BackendName::Stub.as_str() {
            return Err(invalid("expected a backend name other than stub"));
        }
        let (format, address, key_variable, model) = table.built_in(&name).map_or(
            (None, None, None, None),
            |(format, address, key_variable, model)| {
                (
                    Some(format),
                    Some(address.to_owned()),
                    Some(key_variable.to_owned()),
                    Some(model.to_owned()),
                )
            },
        );
        let (Some(format), Some(address), Some(model), Some(key_variable)) = (
            self.format.or(format),
            self.address.or(address),
            self.model.or(model),
            self.key_variable.or(key_variable),
        ) else {
            return Err(invalid(
                "expected format, address, model and key_variable for a backend that is not built in",
            ));
        };
        if model.trim().is_empty() || model.contains('\0') {
            return Err(invalid("expected a nonblank model name"));
        }
        if !identifier(&key_variable, |_| false)
            || key_variable
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
        {
            return Err(invalid(
                "expected an environment variable name in key_variable",
            ));
        }
        let prices = [
            self.price_per_call,
            self.price_per_token,
            self.price_per_input_token,
            self.price_per_output_token,
        ];
        if prices
            .iter()
            .flatten()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err(invalid("expected nonnegative prices"));
        }
        let price = match prices {
            [None, None, None, None] => None,
            [Some(value), None, None, None] => Some(BackendPrice::PerCall(value)),
            [None, Some(value), None, None] => Some(BackendPrice::PerToken {
                input: value,
                output: value,
            }),
            [None, None, input, output] => Some(BackendPrice::PerToken {
                input: input.unwrap_or_default(),
                output: output.unwrap_or_default(),
            }),
            _ => {
                return Err(invalid(
                    "expected one price per call, one per token, or prices per input and output token",
                ));
            }
        };
        if self.images == Some(true) && format != Adapter::SystemOne {
            return Err(invalid("expected images only with the systemone format"));
        }
        if self.request_input_tokens.is_some() && format != Adapter::SystemOne {
            return Err(invalid(
                "expected request_input_tokens only with the systemone format",
            ));
        }
        crate::backend::validate_url(&address)?;
        Ok(BackendEntry::configured(
            name,
            format,
            address,
            key_variable,
            model,
            price,
            self.images,
        )
        .request_tokens(self.request_input_tokens))
    }
}

fn identifier(text: &str, extra: impl Fn(u8) -> bool) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || extra(byte))
}

fn absolute_variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The user's `thinkthen` state folder, `XDG_STATE_HOME` or `~/.local/state`.
pub(crate) fn state_directory() -> Option<PathBuf> {
    let directory = absolute_variable("XDG_STATE_HOME").or_else(|| {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        absolute_variable(home).map(|home| home.join(".local").join("state"))
    })?;
    Some(directory.join("thinkthen"))
}

/// The user's `thinkthen` configuration folder, `XDG_CONFIG_HOME` or `~/.config`.
pub(crate) fn config_directory() -> Option<PathBuf> {
    let directory = absolute_variable("XDG_CONFIG_HOME").or_else(|| {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        absolute_variable(home).map(|home| home.join(".config"))
    })?;
    Some(directory.join("thinkthen"))
}

/// The user's `thinkthen` data folder, `XDG_DATA_HOME` or `~/.local/share` (`%LOCALAPPDATA%` on Windows).
#[cfg(feature = "command")]
pub(crate) fn data_directory() -> Option<PathBuf> {
    let directory = absolute_variable("XDG_DATA_HOME").or_else(|| {
        if cfg!(windows) {
            absolute_variable("LOCALAPPDATA").or_else(|| {
                absolute_variable("USERPROFILE").map(|home| home.join(".local").join("share"))
            })
        } else {
            absolute_variable("HOME").map(|home| home.join(".local").join("share"))
        }
    })?;
    Some(directory.join("thinkthen"))
}

fn path() -> Option<PathBuf> {
    config_directory().map(|dir| dir.join("config.json"))
}

pub(crate) fn load() -> Result<BackendTable, Error> {
    path().map_or_else(|| Ok(BackendTable::default()), |path| load_from(&path))
}

/// Read the configuration file at `path`, as [`load`] reads the home one.
pub(crate) fn load_from(path: &Path) -> Result<BackendTable, Error> {
    let mut table = BackendTable::default();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(table),
        // A folder the client cannot read, or a path too long to open, must not
        // stop a client that may need nothing from the file.
        Err(_) => {
            ignored(path, "could not read the file");
            return Ok(table);
        }
    };
    let location = |error: serde_json::Error| {
        invalid(&format!(
            "expected a configuration object at line {}, column {}",
            error.line(),
            error.column()
        ))
    };
    // Only a file whose top level is foreign, such as an older release's with
    // "schema", is ignored. A wrong value in this shape still fails, because
    // ignoring it would drop the chosen backend.
    let top: serde_json::Value = serde_json::from_slice(&bytes).map_err(location)?;
    if !top.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|field| matches!(field.as_str(), "backend" | "backends" | "retry"))
    }) {
        ignored(path, SHAPE);
        return Ok(table);
    }
    let file: File = serde_json::from_slice(&bytes).map_err(location)?;
    for (name, route) in file.backends {
        let entry = route.admit(name, &table)?;
        table.insert(entry);
    }
    if let Some(retry) = file.retry {
        table.set_retry(retry);
    }
    if let Some(name) = file.backend {
        table
            .set_default(name)
            .map_err(|_| invalid("expected a configured or built-in default backend"))?;
    }
    Ok(table)
}

static WARN_IGNORED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let the command warn about an ignored file. A release builds the command and
/// the bindings in one Cargo run, so the `command` feature reaches the bindings
/// too; a runtime switch keeps libraries embedded in other programs silent.
#[cfg(feature = "command")]
pub(crate) fn warn_ignored() {
    WARN_IGNORED.store(true, std::sync::atomic::Ordering::Relaxed);
}

const SHAPE: &str = "expected an object with only an optional \"backend\" name, \"backends\" (each with format, address, model, key_variable and optional prices) and \"retry\"";

/// Say once per command that a file was ignored, and why: it could not be read,
/// or it is in another shape, such as an older release's.
fn ignored(path: &Path, reason: &str) {
    if WARN_IGNORED.load(std::sync::atomic::Ordering::Relaxed) {
        use std::io::Write;
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            let _ = writeln!(
                std::io::stderr().lock(),
                "thinkthen: warning: ignoring {}: {reason}",
                path.display()
            );
        });
    }
}

fn invalid(reason: &str) -> Error {
    // A file may contain a misplaced secret. Report structure, never input text.
    Error::new(ErrorKind::Settings, format!("config.json: {reason}"))
}
