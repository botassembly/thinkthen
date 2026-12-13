//! Image evidence admitted independently of text and application JSON.

use std::{fmt, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Code, Error};

/// A PNG or JPEG supplied as an image record.
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct Image(Arc<ImageData>);

struct ImageData {
    data: String,
    reference: String,
    format: &'static str,
}

impl Image {
    pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;

    /// Admit encoded PNG or JPEG file bytes.
    ///
    /// # Errors
    /// Returns `record.invalid` if the file signature is unsupported or the file exceeds 16 MiB.
    pub fn new(bytes: &[u8]) -> Result<Self, Error> {
        let format = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "jpg"
        } else {
            return Err(Self::invalid());
        };
        if bytes.len() > Self::MAX_BYTES {
            return Err(Self::invalid());
        }
        Ok(Self(Arc::new(ImageData {
            data: STANDARD.encode(bytes),
            reference: format!("thinkthen-image-{:x}", Sha256::digest(bytes)),
            format,
        })))
    }

    pub(crate) fn reference(&self) -> &str {
        &self.0.reference
    }

    pub(crate) fn data(&self) -> &str {
        &self.0.data
    }

    pub(crate) fn format(&self) -> &'static str {
        self.0.format
    }

    /// The error for a file that is not a PNG or JPEG of at most 16 MiB.
    pub(crate) fn invalid() -> Error {
        Error::from_contract(
            Code::RecordInvalid,
            "image evidence must be a PNG or JPEG of at most 16 MiB",
        )
    }
}

impl TryFrom<String> for Image {
    type Error = Error;

    fn try_from(encoded: String) -> Result<Self, Error> {
        if encoded.len() > Self::MAX_BYTES.div_ceil(3) * 4 {
            return Err(Self::invalid());
        }
        let bytes = STANDARD.decode(encoded).map_err(|_| Self::invalid())?;
        Self::new(&bytes)
    }
}

impl From<Image> for String {
    fn from(image: Image) -> Self {
        image.0.data.clone()
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.0.reference == other.0.reference
    }
}

impl Eq for Image {}

impl fmt::Debug for Image {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Image")
            .field("format", &self.0.format)
            .finish_non_exhaustive()
    }
}
