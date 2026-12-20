//! Where requests go, which model answers, and the key that pays.

use std::fmt;

use crate::core::{Adapter, Error, ErrorKind};

const SYSTEMONE_KEY: &str = "THINKTHEN_API_KEY";
const OPENAI_KEY: &str = "OPENAI_API_KEY";

pub(crate) const DEFAULT_BACKEND: &str = crate::BackendName::SystemOne.as_str();

/// An API key. Its `Debug` form shows nothing of it.
#[derive(Clone)]
pub struct Key(String);

impl Key {
    /// The key `text` without surrounding whitespace, or `None` when nothing is left.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for Key {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        Self::new(text).ok_or_else(|| {
            Error::new(
                ErrorKind::KeyMissing,
                crate::core::diagnostic::requirement(
                    "api_key",
                    "a nonblank credential",
                    "a blank credential (contents redacted)",
                ),
            )
        })
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Key(..)")
    }
}

/// One named remote provider's routing and model bounds.
#[derive(Debug, Clone)]
pub(crate) struct BackendEntry {
    name: String,
    adapter: Option<Adapter>,
    address: String,
    address_variables: &'static [&'static str],
    key_variable: String,
    configured: bool,
    default_model: String,
    limits: crate::Limits,
    price: Option<crate::BackendPrice>,
    images: Option<bool>,
}

impl BackendEntry {
    /// Describe a named backend without resolving credentials.
    #[must_use]
    fn new(
        name: impl Into<String>,
        adapter: Adapter,
        address: impl Into<String>,
        key_variable: impl Into<String>,
        default_model: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            adapter: Some(adapter),
            address: address.into(),
            address_variables: &[],
            key_variable: key_variable.into(),
            configured: false,
            default_model: default_model.into(),
            limits: limits(Some(adapter)),
            price: None,
            images: None,
        }
    }
    pub(crate) fn configured(
        name: String,
        adapter: Adapter,
        address: String,
        key_variable: String,
        model: String,
        price: Option<crate::BackendPrice>,
        images: Option<bool>,
    ) -> Self {
        let mut entry = Self::new(name, adapter, address, key_variable, model);
        entry.price = price;
        entry.images = images;
        entry.configured = true;
        entry
    }

    /// Replace the built-in per-request token charge when the file sets one.
    pub(crate) fn request_tokens(mut self, tokens: Option<usize>) -> Self {
        if tokens.is_some() {
            self.limits.request_tokens = tokens;
        }
        self
    }

    fn format(&self) -> crate::BackendName {
        match self.adapter {
            Some(Adapter::SystemOne) => crate::BackendName::SystemOne,
            Some(Adapter::OpenAi) => crate::BackendName::OpenAi,
            None => crate::BackendName::Stub,
        }
    }
}

/// Named backend definitions resolved once when a client is created.
#[derive(Debug, Clone)]
pub(crate) struct BackendTable {
    entries: Vec<BackendEntry>,
    default: String,
    retry: Option<crate::Retry>,
}

impl Default for BackendTable {
    fn default() -> Self {
        let mut systemone = BackendEntry::new(
            DEFAULT_BACKEND,
            Adapter::SystemOne,
            "https://api.typesafe.ai/v1",
            SYSTEMONE_KEY,
            "jev-1.14.0",
        );
        systemone.address_variables = &["THINKTHEN_URL", "THINKTHEN_BASE_URL"];
        let mut openai = BackendEntry::new(
            crate::BackendName::OpenAi.as_str(),
            Adapter::OpenAi,
            "https://api.openai.com/v1",
            OPENAI_KEY,
            "gpt-6-luna",
        );
        openai.address_variables = &["OPENAI_BASE_URL"];
        let stub = BackendEntry {
            name: crate::BackendName::Stub.as_str().to_owned(),
            adapter: None,
            address: "stub".to_owned(),
            address_variables: &[],
            key_variable: String::new(),
            configured: false,
            default_model: "stub".to_owned(),
            limits: limits(None),
            price: None,
            images: None,
        };
        Self {
            entries: vec![systemone, openai, stub],
            default: DEFAULT_BACKEND.to_owned(),
            retry: None,
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "the built-in request limit is a nonzero constant"
)]
fn limits(adapter: Option<Adapter>) -> crate::Limits {
    use std::num::NonZeroUsize;
    crate::Limits {
        request_bytes: NonZeroUsize::new(96_000).expect("nonzero"),
        questions: if adapter == Some(Adapter::OpenAi) {
            NonZeroUsize::new(400)
        } else {
            None
        },
        options: NonZeroUsize::new(255),
        // Measured on Jev 1.14 for ticket 0875; see `sdlc/planning/jev-ledger.md`.
        request_tokens: (adapter == Some(Adapter::SystemOne)).then_some(260),
        max_asks_per_record: None,
    }
}

impl crate::BackendName {
    /// The built-in model without reading credentials or environment variables.
    #[must_use]
    pub fn default_model(self) -> String {
        BackendTable::default()
            .entries
            .into_iter()
            .find(|entry| entry.name == self.as_str())
            .map_or_else(String::new, |entry| entry.default_model)
    }
}

impl BackendTable {
    pub(crate) fn insert(&mut self, mut entry: BackendEntry) {
        if let Some(previous) = self.entries.iter_mut().find(|old| old.name == entry.name) {
            if previous.adapter == entry.adapter {
                entry.address_variables = previous.address_variables;
            }
            *previous = entry;
        } else {
            self.entries.push(entry);
        }
    }

    /// A built-in remote route's format, address, key variable and model.
    pub(crate) fn built_in(&self, name: &str) -> Option<(Adapter, &str, &str, &str)> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.name == name && !entry.configured)?;
        Some((
            entry.adapter?,
            &entry.address,
            &entry.key_variable,
            &entry.default_model,
        ))
    }

    pub(crate) fn set_default(&mut self, name: String) -> Result<(), Error> {
        self.entry(&name)?;
        self.default = name;
        Ok(())
    }

    pub(crate) fn default_name(&self) -> &str {
        &self.default
    }

    /// The configuration file's retry policy for clients that set none.
    pub(crate) const fn retry(&self) -> Option<crate::Retry> {
        self.retry
    }

    pub(crate) fn set_retry(&mut self, retry: crate::Retry) {
        self.retry = Some(retry);
    }

    pub(crate) fn format(&self, name: &str) -> Result<crate::BackendName, Error> {
        self.entry(name).map(BackendEntry::format)
    }

    pub(crate) fn key_variables(&self) -> impl Iterator<Item = &str> {
        [SYSTEMONE_KEY, OPENAI_KEY].into_iter().chain(
            self.entries
                .iter()
                .filter(|entry| entry.configured)
                .map(|entry| entry.key_variable.as_str()),
        )
    }

    /// The configured price and model of one named backend.
    pub(crate) fn priced(&self, name: &str) -> Result<(Option<crate::BackendPrice>, &str), Error> {
        self.entry(name)
            .map(|entry| (entry.price, entry.default_model.as_str()))
    }

    pub(crate) fn resolve_route(
        &self,
        name: &str,
        url: Option<&str>,
        model: Option<&str>,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Backend, Error> {
        let (entry, model) = self.selected(name, model)?;
        let remote = if let Some(adapter) = entry.adapter {
            let base = url
                .map(str::to_owned)
                .or_else(|| {
                    entry
                        .address_variables
                        .iter()
                        .find_map(|name| variable(name))
                })
                .map(|address| validate_url(&address).map(|_| address))
                .transpose()?
                .unwrap_or_else(|| entry.address.clone());
            Some(Remote {
                base,
                key: None,
                adapter,
                price: entry.price,
            })
        } else {
            None
        };
        Ok(Backend {
            name: entry.name.clone(),
            backend_name: entry.format(),
            remote,
            model: model.to_owned(),
            limits: entry.limits,
            images: entry.images,
        })
    }

    pub(crate) fn authorize(
        &self,
        backend: &mut Backend,
        api_key: Option<&Key>,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<(), Error> {
        let Some(remote) = backend.remote.as_mut() else {
            return Ok(());
        };
        let (entry, _) = self.selected(&backend.name, None)?;
        remote.key = Some(
            api_key
                .cloned()
                .or_else(|| variable(&entry.key_variable).as_deref().and_then(Key::new))
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::KeyMissing,
                        crate::core::diagnostic::requirement(
                            "api_key",
                            &format!("a credential in {}", entry.key_variable),
                            "an unset or blank credential (contents redacted)",
                        ),
                    )
                })?,
        );
        Ok(())
    }

    pub(crate) fn environment_model(
        &self,
        name: &str,
        variable: &impl Fn(&str) -> Option<String>,
    ) -> Result<Option<String>, Error> {
        Ok(if self.entry(name)?.configured {
            variable("THINKTHEN_MODEL")
        } else {
            None
        })
    }

    #[cfg(feature = "layer")]
    pub(crate) fn model<'a>(
        &'a self,
        name: &str,
        model: Option<&'a str>,
    ) -> Result<&'a str, Error> {
        self.selected(name, model).map(|(_, model)| model)
    }

    fn entry(&self, name: &str) -> Result<&BackendEntry, Error> {
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| crate::BackendName::unknown(name))
    }

    fn selected<'a>(
        &'a self,
        name: &str,
        model: Option<&'a str>,
    ) -> Result<(&'a BackendEntry, &'a str), Error> {
        let entry = self.entry(name)?;
        let model = if entry.adapter.is_none() {
            &entry.default_model
        } else {
            model.unwrap_or(&entry.default_model)
        };
        Ok((entry, model))
    }
}

/// One admitted backend and the selected model's limits.
#[derive(Debug, Clone)]
pub(crate) struct Backend {
    name: String,
    backend_name: crate::BackendName,
    remote: Option<Remote>,
    model: String,
    limits: crate::Limits,
    images: Option<bool>,
}

#[derive(Debug, Clone)]
pub(crate) struct Remote {
    base: String,
    pub(crate) key: Option<Key>,
    pub(crate) adapter: Adapter,
    pub(crate) price: Option<crate::BackendPrice>,
}

impl Backend {
    pub(crate) fn backend_name(&self) -> crate::BackendName {
        self.backend_name
    }
    pub(crate) fn base_url(&self) -> Option<&str> {
        self.remote.as_ref().map(|remote| remote.base.as_str())
    }
    pub(crate) fn url(&self) -> String {
        self.remote.as_ref().map_or_else(
            || self.name.clone(),
            |remote| {
                format!(
                    "{}/{}",
                    remote.base.trim_end_matches('/'),
                    remote.adapter.path()
                )
            },
        )
    }

    pub(crate) fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    /// The model this backend asks.
    #[must_use]
    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    pub(crate) fn price(&self) -> Option<crate::BackendPrice> {
        self.remote.as_ref().and_then(|remote| remote.price)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn limits(&self) -> crate::Limits {
        self.limits
    }
    pub(crate) fn check_image(&self) -> Result<(), Error> {
        if self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.adapter.accepts_images(&self.model, self.images))
        {
            Ok(())
        } else {
            Err(Error::from_contract(
                crate::Code::RecordInvalid,
                format!(
                    "the {} backend does not accept image evidence with the selected model",
                    self.name
                ),
            ))
        }
    }

    pub(crate) fn wire_adapter(&self) -> Adapter {
        self.remote
            .as_ref()
            .map_or(Adapter::SystemOne, |remote| remote.adapter)
    }

    /// Stable, non-secret identity of this backend route: wire adapter path,
    /// SHA-256 digest of the normalized base URL, and resolved model.
    pub(crate) fn service_identity(&self) -> crate::results::ServiceIdentity {
        match &self.remote {
            Some(remote) => service_identity_for(Some((remote.adapter, &remote.base)), &self.model),
            None => service_identity_for(None, &self.model),
        }
    }
}

/// Stable service identity for a built-in backend name and model, used for
/// older saved runs that omit `service_identity`.
pub(crate) fn default_service_identity(
    backend: crate::BackendName,
    model: &str,
) -> crate::results::ServiceIdentity {
    let table = BackendTable::default();
    let remote = table
        .built_in(backend.as_str())
        .map(|(adapter, base, _, _)| (adapter, base));
    service_identity_for(remote, model)
}

fn service_identity_for(
    remote: Option<(Adapter, &str)>,
    model: &str,
) -> crate::results::ServiceIdentity {
    use sha2::{Digest, Sha256};
    let (adapter_path, normalized) = match remote {
        Some((adapter, base)) => {
            let path = match adapter {
                Adapter::SystemOne => "/v1/systemone",
                Adapter::OpenAi => "/v1/decisions",
            };
            (path.to_owned(), normalize_base_url(base))
        }
        None => ("stub".to_owned(), "stub".to_owned()),
    };
    let address_digest = format!("sha256:{:x}", Sha256::digest(normalized.as_bytes()));
    crate::results::ServiceIdentity {
        adapter_path,
        address_digest,
        model: model.to_owned(),
    }
}

fn normalize_base_url(base: &str) -> String {
    let Ok(uri) = base.trim().parse::<ureq::http::Uri>() else {
        return base.trim().trim_end_matches('/').to_owned();
    };
    let scheme = uri.scheme_str().unwrap_or("").to_ascii_lowercase();
    let host = uri.host().unwrap_or("").to_ascii_lowercase();
    let port = match (scheme.as_str(), uri.port_u16()) {
        ("https", Some(443)) | ("http", Some(80)) | (_, None) => String::new(),
        (_, Some(port)) => format!(":{port}"),
    };
    let path = uri.path().trim_end_matches('/');
    format!("{scheme}://{host}{port}{path}")
}

/// Refuse unencrypted remote connections before credentials can be sent, and
/// credentials in the URL, which settings and debug output print.
pub(crate) fn validate_url(url: &str) -> Result<ureq::http::Uri, Error> {
    let uri = url.parse::<ureq::http::Uri>().map_err(|_| {
        Error::new(
            ErrorKind::Url,
            crate::core::diagnostic::requirement(
                "url",
                "a valid backend URL",
                "an invalid URL (contents redacted)",
            ),
        )
    })?;
    if uri
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err(Error::new(
            ErrorKind::Url,
            crate::core::diagnostic::requirement(
                "url",
                "an address with no user name or password",
                "a URL holding credentials (contents redacted)",
            ),
        ));
    }
    match (uri.scheme_str(), uri.host()) {
        (Some("https"), Some(_)) | (Some("http"), Some("localhost" | "127.0.0.1" | "[::1]")) => {
            Ok(uri)
        }
        _ => Err(Error::new(
            ErrorKind::Url,
            crate::core::diagnostic::requirement(
                "url",
                "HTTPS, or HTTP to localhost, 127.0.0.1 or [::1]",
                "an insecure nonlocal URL (contents redacted)",
            ),
        )),
    }
}
