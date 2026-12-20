//! Typed client settings resolve the selected backend once and keep keys private.
use crate::{BackendTable, Batch, Engine, Error, ErrorKind, Key, RetryPolicy};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

pub use crate::core::BackendName;

/// The retry policy. It is written out in whole milliseconds; a caller may give
/// each duration in milliseconds or in seconds.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(try_from = "RetryInput")]
#[schemars(with = "RetryInput")]
pub struct Retry {
    max_retries: u32,
    initial_backoff_ms: u64,
    attempt_timeout_ms: NonZeroU64,
}

// The retry policy as a caller writes it. Each duration may be given in whole
// milliseconds or in seconds, not both. Seconds are read as the number was
// written, so 2.01 is 2010 milliseconds, and must come to whole milliseconds.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(rename = "Retry", transform = retry_defaults)]
struct RetryInput {
    #[serde(deserialize_with = "retry_count")]
    #[schemars(schema_with = "retry_count_schema")]
    max_retries: u32,
    #[serde(deserialize_with = "backoff_ms")]
    #[schemars(schema_with = "backoff_ms_schema")]
    initial_backoff_ms: Option<u64>,
    #[serde(deserialize_with = "timeout_ms")]
    #[schemars(schema_with = "timeout_ms_schema")]
    attempt_timeout_ms: Option<NonZeroU64>,
    /// The first back-off in seconds, instead of `initial_backoff_ms`.
    #[serde(deserialize_with = "backoff_seconds")]
    #[schemars(schema_with = "seconds_schema")]
    initial_backoff_seconds: Option<Seconds>,
    /// Each attempt's time limit in seconds, instead of `attempt_timeout_ms`.
    #[serde(deserialize_with = "timeout_seconds")]
    #[schemars(schema_with = "seconds_schema")]
    attempt_timeout_seconds: Option<Seconds>,
}

impl Default for RetryInput {
    fn default() -> Self {
        Self {
            max_retries: crate::retry::DEFAULT_RETRIES,
            initial_backoff_ms: None,
            attempt_timeout_ms: None,
            initial_backoff_seconds: None,
            attempt_timeout_seconds: None,
        }
    }
}

impl TryFrom<RetryInput> for Retry {
    type Error = String;

    fn try_from(input: RetryInput) -> Result<Self, String> {
        fn one(
            millis: Option<u64>,
            seconds: Option<Seconds>,
            name: &str,
        ) -> Result<Option<u64>, String> {
            match (millis, seconds) {
                (Some(_), Some(_)) => Err(crate::core::diagnostic::requirement(
                    name,
                    &format!("one of `{name}_ms` and `{name}_seconds`"),
                    "both",
                )),
                (Some(millis), None) => Ok(Some(millis)),
                (None, Some(Seconds(millis))) => Ok(Some(millis)),
                (None, None) => Ok(None),
            }
        }
        let backoff = one(
            input.initial_backoff_ms,
            input.initial_backoff_seconds,
            "initial_backoff",
        )?;
        let timeout = one(
            input.attempt_timeout_ms.map(NonZeroU64::get),
            input.attempt_timeout_seconds,
            "attempt_timeout",
        )?;
        let defaults = Self::default();
        Ok(Self {
            max_retries: input.max_retries,
            initial_backoff_ms: backoff.unwrap_or(defaults.initial_backoff_ms),
            attempt_timeout_ms: match timeout {
                None => defaults.attempt_timeout_ms,
                Some(millis) => NonZeroU64::new(millis).ok_or_else(|| {
                    crate::core::diagnostic::requirement(
                        "attempt_timeout_seconds",
                        "a positive duration",
                        "zero",
                    )
                })?,
            },
        })
    }
}

/// A duration given in seconds, held as the whole milliseconds it names.
struct Seconds(u64);

fn seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
    field: &str,
) -> Result<Option<Seconds>, D::Error> {
    use serde::Deserialize as _;
    let value = f64::deserialize(deserializer).map_err(|error| {
        serde::de::Error::custom(crate::core::diagnostic::context(field, &error.to_string()))
    })?;
    seconds_to_millis(value)
        .map(|millis| Some(Seconds(millis)))
        .map_err(|received| {
            serde::de::Error::custom(crate::core::diagnostic::requirement(
                field,
                "seconds that come to whole milliseconds",
                received,
            ))
        })
}

// A duration given is a number; null is refused, not read as unset.
fn backoff_ms<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    crate::core::diagnostic::initial_backoff_ms(deserializer).map(Some)
}

fn timeout_ms<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<NonZeroU64>, D::Error> {
    crate::core::diagnostic::attempt_timeout_ms(deserializer).map(Some)
}

fn backoff_seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Seconds>, D::Error> {
    seconds(deserializer, "initial_backoff_seconds")
}

fn timeout_seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Seconds>, D::Error> {
    seconds(deserializer, "attempt_timeout_seconds")
}

/// Whole milliseconds in `seconds`, read from the shortest decimal that names
/// the number, which is the number as the caller wrote it: 2.01 is 2010, not
/// 2009.999… as `2.01 * 1000.0` gives.
fn seconds_to_millis(seconds: f64) -> Result<u64, &'static str> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err("a negative duration");
    }
    // Rust writes a float as its shortest round-trip decimal, with no exponent.
    let text = seconds.to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 3 {
        return Err("a fractional millisecond duration");
    }
    let fraction = format!("{fraction:0<3}");
    whole
        .parse::<u64>()
        .ok()
        .and_then(|whole| whole.checked_mul(1000))
        .zip(fraction.parse::<u64>().ok())
        .and_then(|(whole, fraction)| whole.checked_add(fraction))
        .ok_or("an oversized duration")
}
impl Default for Retry {
    fn default() -> Self {
        Self {
            max_retries: crate::retry::DEFAULT_RETRIES,
            initial_backoff_ms: crate::retry::DEFAULT_BACKOFF_MS,
            attempt_timeout_ms: crate::retry::DEFAULT_TIMEOUT_MS,
        }
    }
}
impl From<RetryPolicy> for Retry {
    fn from(policy: RetryPolicy) -> Self {
        Self {
            max_retries: policy.max_retries as u32,
            initial_backoff_ms: policy.initial_backoff.as_millis() as u64,
            attempt_timeout_ms: NonZeroU64::new(policy.attempt_timeout.as_millis() as u64)
                .unwrap_or(NonZeroU64::MIN),
        }
    }
}
impl Retry {
    /// Maximum resends after a retryable response; the original send is separate.
    pub const MAX_RETRIES: u32 = 10;

    /// Admit a retry policy without rounding fractional milliseconds.
    /// # Errors
    /// Returns a settings error for fractional, zero-timeout or excessive durations.
    pub fn new(
        max_retries: u32,
        initial_backoff: Duration,
        attempt_timeout: Duration,
    ) -> Result<Self, Error> {
        fn millis(value: Duration) -> Result<u64, Error> {
            if !value.subsec_nanos().is_multiple_of(1_000_000) {
                return Err(settings_error(crate::core::diagnostic::requirement(
                    "retry",
                    "durations in whole milliseconds",
                    "a fractional millisecond duration",
                )));
            }
            u64::try_from(value.as_millis()).map_err(|_| {
                settings_error(crate::core::diagnostic::requirement(
                    "retry",
                    "durations within the supported range",
                    "an oversized duration",
                ))
            })
        }
        Ok(Self {
            max_retries: checked_retry_count(max_retries)?,
            initial_backoff_ms: millis(initial_backoff)?,
            attempt_timeout_ms: NonZeroU64::new(millis(attempt_timeout)?).ok_or_else(|| {
                settings_error(crate::core::diagnostic::requirement(
                    "retry.attempt_timeout_ms",
                    "a positive duration",
                    "zero milliseconds",
                ))
            })?,
        })
    }
    fn policy(self) -> Result<RetryPolicy, Error> {
        Ok(RetryPolicy {
            max_retries: usize::try_from(checked_retry_count(self.max_retries)?).map_err(|_| {
                settings_error(crate::core::diagnostic::requirement(
                    "retry.max_retries",
                    "a count within the platform range",
                    "an oversized count",
                ))
            })?,
            initial_backoff: Duration::from_millis(self.initial_backoff_ms),
            attempt_timeout: Duration::from_millis(self.attempt_timeout_ms.get()),
        })
    }
}

/// Immutable operational settings; serialization always omits the API key.
#[non_exhaustive]
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(try_from = "Input", into = "Input")]
#[schemars(with = "Input")]
pub struct Settings {
    backend: Option<Selection>,
    table: Option<Arc<BackendTable>>,
    model: Option<String>,
    url: Option<String>,
    api_key: Option<Key>,
    batch: Option<Batch>,
    max_requests: Option<u64>,
    /// An explicit policy; unset takes the configuration file's, then the default.
    retry: Option<Retry>,
    /// An explicit per-attempt timeout override; preserves other retry fields.
    attempt_timeout_ms: Option<NonZeroU64>,
    /// Whether this client runs in a governed host (such as SQL) with default per-record ask caps.
    governed: bool,
}
#[derive(Debug, Clone)]
struct Selection {
    name: String,
    format: BackendName,
}

impl Selection {
    fn built_in(format: BackendName) -> Self {
        Self {
            name: format.as_str().to_owned(),
            format,
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    #[serde(deserialize_with = "explicit_backend")]
    backend: Option<String>,
    #[serde(default)]
    #[schemars(!default)]
    #[serde(deserialize_with = "crate::core::diagnostic::model")]
    model: Option<String>,
    #[serde(default)]
    #[schemars(!default)]
    #[serde(deserialize_with = "crate::core::diagnostic::url")]
    url: Option<String>,
    #[serde(skip_serializing)]
    #[serde(default)]
    #[schemars(!default)]
    #[serde(deserialize_with = "crate::core::diagnostic::api_key")]
    api_key: Option<String>,
    #[schemars(with = "Option<Batch>")]
    #[serde(default)]
    #[schemars(!default)]
    #[serde(deserialize_with = "crate::core::diagnostic::batch")]
    batch: Option<serde_json::Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "retry_schema")]
    #[serde(deserialize_with = "explicit_retry")]
    retry: Option<Retry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::core::diagnostic::max_requests")]
    max_requests: Option<u64>,
}
impl Settings {
    /// Copy only the explicit key from another snapshot without exposing bytes.
    #[cfg(feature = "layer")]
    #[must_use]
    pub fn copy_api_key(mut self, source: &Self) -> Self {
        self.api_key = source.api_key.clone();
        self
    }
    pub(crate) fn resolved(
        backend: &crate::backend::Backend,
        table: Arc<BackendTable>,
        batch: Batch,
        retry: Retry,
        max_requests: Option<u64>,
    ) -> Self {
        Self {
            backend: Some(Selection {
                name: backend.name().to_owned(),
                format: backend.backend_name(),
            }),
            table: Some(table),
            model: Some(backend.model().to_owned()),
            url: backend.base_url().map(str::to_owned),
            api_key: None,
            batch: Some(batch),
            max_requests,
            retry: Some(retry),
            attempt_timeout_ms: None,
            governed: false,
        }
    }
    /// Admit canonical settings without resolving environment variables.
    /// # Errors
    /// Returns a settings or key error.
    pub fn from_json(json: &str) -> Result<Self, Error> {
        serde_json::from_str::<Input>(json)
            .map_err(|error| {
                settings_error(crate::core::diagnostic::context(
                    "settings",
                    &error.to_string(),
                ))
            })?
            .try_into()
    }
    /// The explicit backend's wire format, or System One before resolving a default.
    #[must_use]
    pub const fn backend(&self) -> BackendName {
        match &self.backend {
            Some(backend) => backend.format,
            None => BackendName::SystemOne,
        }
    }
    /// Select a built-in backend by name.
    #[must_use]
    pub fn with_backend(mut self, backend: BackendName) -> Self {
        self.backend = Some(Selection::built_in(backend));
        self
    }
    /// Select a name from the local configuration or built-in backend table.
    /// # Errors
    /// Returns a configuration error or `usage.backend` if the name is unknown.
    pub fn with_backend_name(mut self, name: &str) -> Result<Self, Error> {
        self.backend = Some(match name.parse() {
            Ok(format) => Selection::built_in(format),
            Err(_) => {
                let table = self.load_table()?;
                let format = table.format(name)?;
                self.table = Some(table);
                Selection {
                    name: name.to_owned(),
                    format,
                }
            }
        });
        Ok(self)
    }
    /// Resolve the selected name to its wire format.
    /// # Errors
    /// Returns a configuration error or `usage.backend` before reading credentials.
    pub fn resolve_backend(
        &self,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<BackendName, Error> {
        let (table, name) = self.select(&variable)?;
        table.format(&name)
    }

    fn load_table(&self) -> Result<Arc<BackendTable>, Error> {
        self.table
            .clone()
            .map_or_else(|| crate::config::load().map(Arc::new), Ok)
    }

    fn select(
        &self,
        variable: &impl Fn(&str) -> Option<String>,
    ) -> Result<(Arc<BackendTable>, String), Error> {
        let name = self
            .backend
            .as_ref()
            .map(|backend| backend.name.clone())
            .or_else(|| variable("THINKTHEN_BACKEND"));
        let table = self.load_table()?;
        let name = name.unwrap_or_else(|| table.default_name().to_owned());
        Ok((table, name))
    }

    fn environment_model(
        &self,
        table: &BackendTable,
        name: &str,
        variable: &impl Fn(&str) -> Option<String>,
    ) -> Result<Option<String>, Error> {
        if self.model.is_some() {
            Ok(None)
        } else {
            table.environment_model(name, variable)
        }
    }

    /// Supply a direct API key; it takes precedence over the selected variable.
    #[must_use]
    pub fn api_key(mut self, api_key: Key) -> Self {
        self.api_key = Some(api_key);
        self
    }
    /// Select an explicit model.
    #[must_use]
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }
    /// Override the backend address using the library's URL policy.
    #[must_use]
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }
    /// Select a validated batch size.
    #[must_use]
    pub fn batch(mut self, batch: Batch) -> Self {
        self.batch = Some(batch);
        self
    }
    /// Bound actual send attempts over the resulting client's lifetime.
    /// None is unlimited; zero prevents every remote send. Clones share the allowance.
    /// Once it is spent, a call ends with [`Code::LocalRequestLimit`](crate::Code): a record
    /// refused before a later record's answer, which a request already sent keeps, first gets a
    /// failed row with that code in its place.
    #[must_use]
    pub fn max_requests(mut self, max_requests: Option<u64>) -> Self {
        self.max_requests = max_requests;
        self
    }
    /// The configured client-lifetime request allowance, not a remaining balance.
    #[must_use]
    pub const fn request_limit(&self) -> Option<u64> {
        self.max_requests
    }
    /// Admit a command or explicit from-environment construction's allowance.
    pub(crate) fn environment_request_limit(mut self, text: Option<String>) -> Result<Self, Error> {
        if self.max_requests.is_none() {
            self.max_requests = text
                .map(|text| {
                    text.parse::<u64>().map_err(|_| {
                        settings_error(crate::core::diagnostic::requirement(
                            "max_requests",
                            "an unsigned integer",
                            "an invalid request allowance (contents redacted)",
                        ))
                    })
                })
                .transpose()?;
        }
        Ok(self)
    }
    /// Select a validated retry policy.
    #[must_use]
    pub fn retry(mut self, retry: Retry) -> Self {
        self.retry = Some(retry);
        self
    }
    /// Admit a command's per-attempt timeout in seconds without replacing other retry fields.
    #[cfg(feature = "command")]
    pub(crate) fn attempt_timeout_seconds(mut self, text: Option<String>) -> Result<Self, Error> {
        if let Some(text) = text {
            let value = text.parse::<f64>().map_err(|_| {
                settings_error(crate::core::diagnostic::requirement(
                    "timeout",
                    "a positive number of seconds",
                    &format!("`{}`", crate::escape_diagnostic(&text)),
                ))
            })?;
            let millis = seconds_to_millis(value).map_err(|received| {
                settings_error(crate::core::diagnostic::requirement(
                    "timeout",
                    "seconds that come to whole milliseconds",
                    received,
                ))
            })?;
            let timeout = NonZeroU64::new(millis).ok_or_else(|| {
                settings_error(crate::core::diagnostic::requirement(
                    "timeout",
                    "a positive duration",
                    "zero",
                ))
            })?;
            self.attempt_timeout_ms = Some(timeout);
        }
        Ok(self)
    }
    #[cfg(feature = "layer")]
    pub(crate) fn sql_selection(
        mut self,
        variable: &impl Fn(&str) -> Option<String>,
        admit: impl FnOnce(&BackendTable, &str, &str) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let (table, name) = self.select(variable)?;
        let environment_model = self.environment_model(&table, &name, variable)?;
        let model = table.model(
            &name,
            self.model.as_deref().or(environment_model.as_deref()),
        )?;
        admit(&table, &name, model)?;
        self.model = Some(model.to_owned());
        self.backend = Some(Selection {
            format: table.format(&name)?,
            name,
        });
        self.table = Some(table);
        Ok(self)
    }

    /// Read settings JSON against this backend table in place of the home configuration file.
    #[cfg(feature = "layer")]
    pub(crate) fn from_json_with_table(json: &str, table: BackendTable) -> Result<Self, Error> {
        let input = serde_json::from_str::<Input>(json).map_err(|error| {
            settings_error(crate::core::diagnostic::context(
                "settings",
                &error.to_string(),
            ))
        })?;
        Self::from_input(input, Some(Arc::new(table)))
    }
    #[cfg(feature = "layer")]
    pub(crate) fn sql_retry_limit(mut self) -> Result<Self, Error> {
        // The process owner's configuration file may raise it; a SQL caller may not.
        let limit = Retry::default().max_retries;
        if self.retry.is_some_and(|retry| retry.max_retries > limit) {
            return Err(settings_error(crate::core::diagnostic::requirement(
                "retry.max_retries",
                &format!("a SQL retry count no greater than the default {limit}"),
                "an increased retry count",
            )));
        }
        self.governed = true;
        Ok(self)
    }
    /// Resolve only this backend's environment and create its reusable engine.
    /// The engine keeps `variable` as its key source, so a route to another
    /// configured backend reads that backend's key from it too.
    /// # Errors
    /// Returns the shared backend, URL, credential, batch or policy error.
    pub fn engine(
        &self,
        variable: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Result<Engine, Error> {
        let (table, name) = self.select(&variable)?;
        let environment_model = self.environment_model(&table, &name, &variable)?;
        let mut backend = table.resolve_route(
            &name,
            self.url.as_deref(),
            self.model.as_deref().or(environment_model.as_deref()),
            &variable,
        )?;
        table.authorize(&mut backend, self.api_key.as_ref(), &variable)?;
        let batch = match self.batch {
            Some(batch) => batch,
            None if backend.backend_name() == BackendName::Stub => Batch::default(),
            None => Batch::resolve(None, &variable)?,
        };
        let mut retry = self.retry.or(table.retry()).unwrap_or_default();
        if let Some(timeout_ms) = self.attempt_timeout_ms {
            retry.attempt_timeout_ms = timeout_ms;
        }
        let retry = retry.policy()?;
        let mut engine = Engine::new(backend, table).batch(batch).retry_policy(retry);
        engine.governed = self.governed;
        engine.variables = Arc::new(variable);
        engine.account = crate::usage::Account::new(self.max_requests);
        // A route on this client shares its totals, so its price goes on the record too.
        engine.account.note_price(engine.backend_price());
        Ok(engine)
    }
}
impl TryFrom<Input> for Settings {
    type Error = Error;
    fn try_from(value: Input) -> Result<Self, Error> {
        Self::from_input(value, None)
    }
}
impl Settings {
    /// Read settings JSON, resolving a configured backend name against `table` alone when
    /// one is given, so no other configuration file is read.
    fn from_input(value: Input, table: Option<Arc<BackendTable>>) -> Result<Self, Error> {
        let api_key = value.api_key.map(|key| key.parse()).transpose()?;
        let settings = Self {
            model: value.model,
            url: value.url,
            api_key,
            batch: value
                .batch
                .map(|value| {
                    value
                        .as_u64()
                        .ok_or_else(|| {
                            Error::new(
                                ErrorKind::Batch,
                                crate::core::diagnostic::requirement(
                                    "batch",
                                    "a positive integer",
                                    "a noninteger or out-of-range value (contents redacted)",
                                ),
                            )
                        })
                        .and_then(Batch::try_from)
                })
                .transpose()?,
            retry: value.retry,
            max_requests: value.max_requests,
            table,
            ..Self::default()
        };
        match value.backend {
            Some(name) => settings.with_backend_name(&name),
            None => Ok(settings),
        }
    }
}
impl From<Settings> for Input {
    fn from(value: Settings) -> Self {
        Self {
            backend: value.backend.map(|backend| backend.name),
            model: value.model,
            url: value.url,
            api_key: None,
            batch: value
                .batch
                .map(|batch| serde_json::Number::from(batch.get().get())),
            retry: value.retry,
            max_requests: value.max_requests,
        }
    }
}
fn settings_error(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Settings, message)
}

fn explicit_backend<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    crate::core::diagnostic::backend(deserializer).map(Some)
}

fn explicit_retry<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Retry>, D::Error> {
    crate::core::diagnostic::retry(deserializer).map(Some)
}

fn checked_retry_count(value: u32) -> Result<u32, Error> {
    if value > Retry::MAX_RETRIES {
        return Err(settings_error(crate::core::diagnostic::requirement(
            "retry.max_retries",
            &format!("an integer from 0 through {}", Retry::MAX_RETRIES),
            "an oversized count",
        )));
    }
    Ok(value)
}

fn retry_count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let count = crate::core::diagnostic::max_retries(deserializer)?;
    checked_retry_count(count).map_err(serde::de::Error::custom)
}

/// The schema names the built-in policy; the configuration file may change it.
fn retry_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut schema = generator.subschema_for::<Retry>();
    schema.insert(
        "default".to_owned(),
        serde_json::to_value(Retry::default()).unwrap_or_default(),
    );
    schema
}

fn retry_count_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"integer", "format":"uint32", "minimum":0, "maximum":Retry::MAX_RETRIES})
}

/// The defaults are the built-in policy's, though unset durations hold nothing.
fn retry_defaults(schema: &mut schemars::Schema) {
    let defaults = serde_json::to_value(Retry::default()).unwrap_or_default();
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        for (name, value) in defaults.as_object().into_iter().flatten() {
            if let Some(property) = properties
                .get_mut(name)
                .and_then(serde_json::Value::as_object_mut)
            {
                property.insert("default".to_owned(), value.clone());
            }
        }
    }
}

fn backoff_ms_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"integer", "format":"uint64", "minimum":0})
}

fn timeout_ms_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"integer", "format":"uint64", "minimum":1})
}

fn seconds_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"number", "minimum":0})
}
