//! Named questions with independent outcomes for one record.

use std::collections::BTreeMap;

use crate::core::{
    Answer, Ask, AskAnswer, Error, Function, Outcome, Pointer, Record, Toolbox, ToolboxQuestion,
};

/// Every question in a toolbox, answered independently for each record.
#[derive(Debug, serde::Serialize)]
pub(crate) struct Annotate {
    questions: Vec<(String, ToolboxQuestion)>,
    #[serde(skip)]
    complete_choices: bool,
}

impl Annotate {
    /// Use every named question in the toolbox, in name order.
    #[must_use]
    pub(crate) fn new(toolbox: &Toolbox) -> Self {
        Self {
            complete_choices: false,
            questions: toolbox
                .questions()
                .map(|(name, question)| (name.to_owned(), question.clone()))
                .collect(),
        }
    }

    pub(crate) fn complete_choices(mut self) -> Self {
        self.complete_choices = true;
        self
    }

    // The engine concatenates rounds. Replay each round's ask counts to recover
    // each question's own history, including its record-specific field.
    #[expect(
        clippy::expect_used,
        reason = "the packer delivers one answer per prepared ask in round order"
    )]
    fn route(
        &self,
        record: &crate::core::AdmittedRecord,
        limits: crate::core::Limits,
        answers: &[Result<AskAnswer, Error>],
    ) -> Vec<Entry<'_>> {
        let replay_limits = limits.with_max_asks_per_record(None);
        let mut entries: Vec<_> = self
            .questions
            .iter()
            .map(|(name, question)| {
                let prepared = field(question, record.record()).and_then(|text| {
                    let member = crate::core::AdmittedRecord::with_text_and_root(
                        text,
                        record.record().root_json().map(ToOwned::to_owned),
                    );
                    question
                        .try_asks_record(&member, replay_limits)
                        .map(|asks| (member, asks))
                });
                let (text, pending, error) = match prepared {
                    Ok((text, asks)) => (text, asks, None),
                    Err(error) => (
                        crate::core::AdmittedRecord::text(""),
                        Vec::new(),
                        Some(error),
                    ),
                };
                Entry {
                    name,
                    question,
                    text,
                    pending,
                    error,
                    history: Vec::new(),
                }
            })
            .collect();
        if answers.is_empty() {
            return entries;
        }
        let mut answers = answers.iter().peekable();
        loop {
            for entry in &mut entries {
                for _ in std::mem::take(&mut entry.pending) {
                    entry.history.push(
                        answers
                            .next()
                            .expect("the packer delivers every ask's answer")
                            .clone(),
                    );
                }
                if entry.error.is_none() {
                    match Function::followup_record(
                        crate::core::FunctionAnswers::new(
                            entry.question,
                            &entry.text,
                            &entry.history,
                        ),
                        replay_limits,
                    ) {
                        Ok(asks) => entry.pending = asks,
                        Err(error) => entry.error = Some(error),
                    }
                }
            }
            if answers.peek().is_none() {
                return entries;
            }
        }
    }
}

struct Entry<'a> {
    name: &'a str,
    question: &'a ToolboxQuestion,
    text: crate::core::AdmittedRecord,
    pending: Vec<Ask>,
    error: Option<Error>,
    history: Vec<Result<AskAnswer, Error>>,
}

fn field(question: &ToolboxQuestion, record: &Record) -> Result<String, Error> {
    record.field_at(question.on().unwrap_or(&Pointer::default()))
}

impl Function for Annotate {
    #[expect(
        clippy::expect_used,
        reason = "the packer passes a prepared ask's position"
    )]
    fn stub_key(
        context: crate::core::FunctionAnswers<'_, Self>,
        _identity: &str,
        limits: crate::core::Limits,
        mut position: usize,
    ) -> [u8; 32] {
        let entries = context
            .question()
            .route(context.record(), limits, context.answers());
        entries
            .into_iter()
            .find_map(|entry| {
                if position < entry.pending.len() {
                    Some(super::stub_key(
                        entry.question.stub_identity(),
                        entry.text.field(),
                        entry.history.len(),
                        position,
                    ))
                } else {
                    position -= entry.pending.len();
                    None
                }
            })
            .expect("prepared annotation ask")
    }
    fn try_asks_record(
        &self,
        record: &crate::core::AdmittedRecord,
        limits: crate::core::Limits,
    ) -> Result<Vec<Ask>, Error> {
        let mut all = Vec::new();
        for (_, question) in &self.questions {
            let Ok(text) = field(question, record.record()) else {
                continue;
            };
            let member = crate::core::AdmittedRecord::with_text_and_root(
                text,
                record.record().root_json().map(ToOwned::to_owned),
            );
            let member_limits = match limits.remaining_asks(all.len()) {
                Some(0) => limits.with_max_asks_per_record(std::num::NonZeroUsize::new(1)),
                Some(remaining) => {
                    limits.with_max_asks_per_record(std::num::NonZeroUsize::new(remaining))
                }
                None => limits,
            };
            match question.try_asks_record(&member, member_limits) {
                Ok(asks) => {
                    limits.check_asks(all.len(), asks.len())?;
                    all.extend(asks);
                }
                Err(error) if error.is_ask_cap() => {
                    return Err(limits
                        .max_asks_per_record
                        .map_or(error, |cap| crate::core::Limits::asks_exceeded(cap.get())));
                }
                Err(_) => {}
            }
        }
        Ok(all)
    }

    fn followup_record(
        context: crate::core::FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> Result<Vec<Ask>, Error> {
        let question = context.question();
        let record = context.record();
        let answers = context.answers();
        let entries = question.route(record, limits, answers);
        let next_count = entries
            .iter()
            .fold(0usize, |acc, entry| acc.saturating_add(entry.pending.len()));
        limits.check_asks(answers.len(), next_count)?;
        Ok(entries
            .into_iter()
            .flat_map(|entry| entry.pending)
            .collect())
    }

    fn read_record(
        context: crate::core::FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> Outcome {
        let question = context.question();
        let record = context.record();
        let answers = context.answers();
        let entries: BTreeMap<_, _> = question
            .route(record, limits, answers)
            .into_iter()
            .map(|entry| {
                let outcome = match entry.error {
                    Some(error) => Outcome::Failed { error },
                    None => match (question.complete_choices, entry.question.function()) {
                        (true, crate::core::ToolboxFunction::Choose(choice)) => {
                            crate::core::questions::complete_choice(
                                crate::core::FunctionAnswers::new(
                                    choice,
                                    &entry.text,
                                    &entry.history,
                                ),
                                limits,
                            )
                        }
                        _ => Function::read_record(
                            crate::core::FunctionAnswers::new(
                                entry.question,
                                &entry.text,
                                &entry.history,
                            ),
                            limits,
                        ),
                    },
                };
                (entry.name.to_owned(), outcome)
            })
            .collect();
        Outcome::Answered {
            answer: Answer::Annotations(entries),
            p: None,
            detail: None,
        }
    }
}
