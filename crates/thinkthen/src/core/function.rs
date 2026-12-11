//! The functions. Each turns field into asks and reads the answers into a row.

pub(crate) mod annotate;
pub(crate) mod choose;
pub(crate) mod decide;
pub(crate) mod find;
pub(crate) mod rank;
pub(crate) mod recognize;
pub(crate) mod relate;
pub(crate) mod score;
pub(crate) mod tag;

/// `text` quoted as a JSON string, then `question`, as every function asks it.
#[expect(clippy::expect_used, reason = "a string always serializes")]
fn quoted(text: &str, question: &str) -> String {
    let text = serde_json::to_string(text).expect("a string serializes");
    format!("The text is {text}. {question}")
}

/// The text `quoted` put in `ask`, and the same question asked of that text
/// sent once as the request state.
pub(crate) fn unquoted(mut ask: crate::core::Ask) -> Option<(String, crate::core::Ask)> {
    let instructions = ask.instructions_mut()?;
    let rest = instructions.strip_prefix("The text is ")?;
    let mut values = serde_json::Deserializer::from_str(rest).into_iter::<String>();
    let text = values.next()?.ok()?;
    let question = rest.get(values.byte_offset()..)?.strip_prefix(". ")?;
    *instructions = format!("Use the text in the request state. {question}");
    let state = std::sync::Arc::from(text.as_str());
    Some((text, ask.with_state(state)))
}

fn evidence(record: &crate::core::AdmittedRecord, question: &str) -> String {
    if record.record().image.is_some() {
        format!("Use the image in the request state. {question}")
    } else {
        quoted(record.field(), question)
    }
}

pub(crate) fn stub_key(identity: &str, field: &str, round: usize, position: usize) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for field in [
        identity.as_bytes(),
        field.as_bytes(),
        &(round as u64).to_be_bytes(),
        &(position as u64).to_be_bytes(),
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}

/// A question that prepares rounds and reads the answers for one record.
pub(crate) trait Function: Send + Sync + Sized + 'static {
    /// Deterministic caller-test key for one ask in this question's local round.
    /// Composite questions delegate to the member's own content and field.
    #[must_use]
    fn stub_key(
        context: FunctionAnswers<'_, Self>,
        identity: &str,
        _limits: crate::core::Limits,
        position: usize,
    ) -> [u8; 32] {
        stub_key(
            identity,
            context.record().field(),
            context.answers().len(),
            position,
        )
    }

    /// Prepare this admitted record's initial asks for the selected limits.
    ///
    /// # Errors
    /// Returns this record's preparation error.
    fn try_asks_record(
        &self,
        record: &crate::core::AdmittedRecord,
        limits: crate::core::Limits,
    ) -> Result<Vec<crate::core::Ask>, crate::core::Error>;

    /// Prepare a dependent round using the original question and matched answers.
    ///
    /// # Errors
    /// Returns this record's preparation or answer error.
    fn followup_record(
        context: FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> Result<Vec<crate::core::Ask>, crate::core::Error> {
        let _ = (context, limits);
        Ok(Vec::new())
    }

    /// Read this question's matched record and complete answer history.
    fn read_record(
        context: FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> crate::core::Outcome;
}

/// An admitted record and its answers, bound to the question that asked them.
///
/// The packer constructs this context after matching every reply to its ask.
/// Callers cannot construct it, replace its question or inject answer vectors.
///
/// ```compile_fail
/// use thinkthen::core::{AdmittedRecord, Decide, FunctionAnswers, Record};
/// let question = Decide::new("Yes?").unwrap();
/// let record = AdmittedRecord::new(Record::text("field")).unwrap();
/// let forged = FunctionAnswers::new(&question, &record, &[]);
/// ```
#[derive(Debug)]
pub(crate) struct FunctionAnswers<'a, F: Function> {
    question: &'a F,
    record: &'a crate::core::AdmittedRecord,
    answers: &'a [Result<crate::core::AskAnswer, crate::core::Error>],
}

impl<'a, F: Function> FunctionAnswers<'a, F> {
    pub(crate) const fn new(
        question: &'a F,
        record: &'a crate::core::AdmittedRecord,
        answers: &'a [Result<crate::core::AskAnswer, crate::core::Error>],
    ) -> Self {
        Self {
            question,
            record,
            answers,
        }
    }

    /// The original question, with the configuration used to prepare the asks.
    #[must_use]
    pub(crate) const fn question(&self) -> &'a F {
        self.question
    }

    /// The admitted record that supplied the field.
    #[must_use]
    pub(crate) const fn record(&self) -> &'a crate::core::AdmittedRecord {
        self.record
    }

    /// One decoded answer or error for every ask, in round order.
    pub(crate) const fn answers(&self) -> &'a [Result<crate::core::AskAnswer, crate::core::Error>] {
        self.answers
    }

    pub(crate) const fn for_function<G: Function>(
        &self,
        question: &'a G,
    ) -> FunctionAnswers<'a, G> {
        FunctionAnswers::new(question, self.record, self.answers)
    }
}

/// Read the sole answer delivered for a single-ask question.
#[expect(
    clippy::expect_used,
    reason = "the matched history contains the question's sole answer"
)]
fn single(
    answers: &[Result<crate::core::AskAnswer, crate::core::Error>],
) -> Result<&crate::core::AskAnswer, crate::core::Error> {
    answers
        .first()
        .expect("one ask")
        .as_ref()
        .map_err(Clone::clone)
}
