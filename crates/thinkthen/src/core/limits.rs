//! Bounds admitted with a backend's selected model and per-record ask caps.

use std::num::NonZeroUsize;

use super::questions::{AnnotatableQuestion, Question};
use super::{Code, Error};

/// Default per-record ask cap for governed modes (SQL hosts, serving mode, routines).
pub(crate) const GOVERNED_MAX_ASKS_PER_RECORD: usize = 32;

/// Default per-record ask cap for token-level functions (`recognize`, `relate`) in governed modes.
pub(crate) const GOVERNED_TOKEN_MAX_ASKS_PER_RECORD: usize = 512;

/// Backend bounds used by functions and request packing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Maximum encoded request bytes.
    pub(crate) request_bytes: NonZeroUsize,
    /// Maximum questions per request, or no additional cap.
    pub(crate) questions: Option<NonZeroUsize>,
    /// Maximum options per choice, including a none option.
    pub(crate) options: Option<NonZeroUsize>,
    /// Input tokens the backend bills for each request beyond what it sends, or
    /// none when every question quotes its record's text.
    pub(crate) request_tokens: Option<usize>,
    /// Maximum asks permitted for a single record across all rounds, or uncapped.
    pub(crate) max_asks_per_record: Option<NonZeroUsize>,
}

impl Limits {
    /// Return a copy of these limits with an explicit per-record ask cap.
    #[must_use]
    pub(crate) const fn with_max_asks_per_record(
        mut self,
        max_asks_per_record: Option<NonZeroUsize>,
    ) -> Self {
        self.max_asks_per_record = max_asks_per_record;
        self
    }

    /// Build the canonical `record.too-large` refusal for an exceeded ask cap.
    #[must_use]
    pub(crate) fn asks_exceeded(cap: usize) -> Error {
        Error::from_contract(
            Code::RecordTooLarge,
            format!("the record exceeds the max_asks_per_record limit of {cap} asks"),
        )
        .with_ask_cap()
    }

    /// Enforce `already_asked + next_asks <= max_asks_per_record` before allocating asks.
    ///
    /// # Errors
    /// Returns `record.too-large` when the record would exceed its ask cap.
    pub(crate) fn check_asks(self, already_asked: usize, next_asks: usize) -> Result<(), Error> {
        if let Some(cap) = self.max_asks_per_record {
            let total = already_asked.saturating_add(next_asks);
            if total > cap.get() {
                return Err(Error::from_contract(
                    Code::RecordTooLarge,
                    format!(
                        "the record requires {total} asks, exceeding the max_asks_per_record limit of {}",
                        cap.get()
                    ),
                )
                .with_ask_cap());
            }
        }
        Ok(())
    }

    /// Remaining ask budget after `already_asked` asks, or `None` when uncapped.
    #[must_use]
    pub(crate) fn remaining_asks(self, already_asked: usize) -> Option<usize> {
        self.max_asks_per_record
            .map(|cap| cap.get().saturating_sub(already_asked))
    }
}

/// Default governed per-record ask cap for `question`: 512 for token-level
/// `recognize`/`relate` (including `annotate` forms containing them), 32 otherwise.
#[expect(
    clippy::expect_used,
    reason = "built-in governed ask limits are nonzero constants"
)]
#[must_use]
pub(crate) fn governed_max_asks(question: &Question) -> NonZeroUsize {
    let token_level = match question {
        Question::Recognize(_) | Question::Relate(_) => true,
        Question::Annotate(form) => form.questions().values().any(|entry| {
            matches!(
                entry,
                AnnotatableQuestion::Recognize(_) | AnnotatableQuestion::Relate(_)
            )
        }),
        _ => false,
    };
    let cap = if token_level {
        GOVERNED_TOKEN_MAX_ASKS_PER_RECORD
    } else {
        GOVERNED_MAX_ASKS_PER_RECORD
    };
    NonZeroUsize::new(cap).expect("nonzero governed ask cap")
}
