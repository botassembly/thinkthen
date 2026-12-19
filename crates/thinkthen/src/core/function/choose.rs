//! Choose the best fitting option, or report not sure.

use std::borrow::Cow;

use crate::core::{
    Answer, Ask, ChoiceOption, Code, Error, ErrorKind, Outcome, Pointer, Threshold, Verdict,
};

/// Maximum options admitted per record for dynamic `choices_field` (including
/// optional `none_of_the_above`).
pub(crate) const MAX_DYNAMIC_CHOICES: usize = 32;

/// Per-record dynamic choice configuration, boxed so `ChoiceSource` adds zero
/// inline bytes to `Choose` and `Question`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct DynamicChoices {
    pub(crate) choices_field: Pointer,
    pub(crate) none_of_the_above: Option<ChoiceOption>,
}

/// Static options fixed at question admission, or per-record options read at a
/// JSON Pointer from each record's root JSON.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) enum ChoiceSource {
    /// Fixed choices shared across every record.
    Static(Vec<ChoiceOption>),
    /// Per-record choices read from a JSON array at `choices_field`.
    Dynamic(Box<DynamicChoices>),
}

/// A choice question with ordered options (static or per-record).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Choose {
    pub(crate) text: String,
    pub(crate) source: ChoiceSource,
    pub(crate) threshold: Threshold,
}

impl Choose {
    /// A question and its static options, in order.
    ///
    /// # Errors
    /// Returns `usage.question` for a blank question, fewer than two options,
    /// or duplicate option labels.
    pub(crate) fn new(
        text: impl Into<String>,
        options: impl IntoIterator<Item = ChoiceOption>,
    ) -> Result<Self, Error> {
        let text = text.into();
        let options: Vec<_> = options.into_iter().collect();
        validate_question_text(&text)?;
        if options.len() < crate::core::questions::MIN_CHOICES {
            return Err(Error::new(
                ErrorKind::Question,
                crate::core::diagnostic::requirement(
                    "choices",
                    &format!("at least {} choices", crate::core::questions::MIN_CHOICES),
                    &format!("{} choices", options.len()),
                ),
            ));
        }
        if !crate::core::ask::distinct_labels(options.iter().map(ChoiceOption::label)) {
            return Err(Error::new(
                ErrorKind::Question,
                crate::core::diagnostic::requirement(
                    "choices",
                    "distinct labels",
                    "repeated labels (contents redacted)",
                ),
            ));
        }
        Ok(Self {
            text,
            source: ChoiceSource::Static(options),
            threshold: Threshold::default(),
        })
    }

    /// A question whose options come from each record at `choices_field`, with
    /// an optional `none_of_the_above` choice appended per record.
    ///
    /// # Errors
    /// Returns `usage.question` for a blank question or an unsafe
    /// `none_of_the_above` option.
    pub(crate) fn dynamic(
        text: impl Into<String>,
        choices_field: Pointer,
        none_of_the_above: Option<ChoiceOption>,
    ) -> Result<Self, Error> {
        let text = text.into();
        validate_question_text(&text)?;
        if let Some(option) = &none_of_the_above {
            crate::core::ask::admit_dynamic_option(option, "none_of_the_above", false)?;
        }
        Ok(Self {
            text,
            source: ChoiceSource::Dynamic(Box::new(DynamicChoices {
                choices_field,
                none_of_the_above,
            })),
            threshold: Threshold::default(),
        })
    }

    /// Static options, or `None` when options are supplied per record.
    #[must_use]
    pub(crate) fn static_options(&self) -> Option<&[ChoiceOption]> {
        match &self.source {
            ChoiceSource::Static(options) => Some(options),
            ChoiceSource::Dynamic(_) => None,
        }
    }

    /// Mutable static options, or `None` when options are supplied per record.
    pub(crate) fn static_options_mut(&mut self) -> Option<&mut Vec<ChoiceOption>> {
        match &mut self.source {
            ChoiceSource::Static(options) => Some(options),
            ChoiceSource::Dynamic(_) => None,
        }
    }

    /// Whether this choice reads candidates per record.
    #[must_use]
    pub(crate) const fn is_dynamic(&self) -> bool {
        matches!(self.source, ChoiceSource::Dynamic(_))
    }

    /// The per-record candidate pointer when dynamic.
    #[must_use]
    pub(crate) fn choices_field(&self) -> Option<&Pointer> {
        match &self.source {
            ChoiceSource::Dynamic(dynamic) => Some(&dynamic.choices_field),
            ChoiceSource::Static(_) => None,
        }
    }

    /// The optional fallback choice appended to each record's dynamic choices.
    #[must_use]
    pub(crate) fn none_of_the_above(&self) -> Option<&ChoiceOption> {
        match &self.source {
            ChoiceSource::Dynamic(dynamic) => dynamic.none_of_the_above.as_ref(),
            ChoiceSource::Static(_) => None,
        }
    }

    /// Resolve and validate the ordered option list for `record`.
    ///
    /// # Errors
    /// For dynamic choices, returns `record.missing` when `choices_field` is
    /// absent or null, or `record.invalid` when the array violates count,
    /// format, byte-cap, display-safety, uniqueness, or `none_of_the_above`
    /// collision rules.
    pub(crate) fn resolve_options<'a>(
        &'a self,
        record: &crate::core::AdmittedRecord,
    ) -> Result<Cow<'a, [ChoiceOption]>, Error> {
        match &self.source {
            ChoiceSource::Static(options) => Ok(Cow::Borrowed(options)),
            ChoiceSource::Dynamic(dynamic) => resolve_dynamic(
                record,
                &dynamic.choices_field,
                dynamic.none_of_the_above.as_ref(),
            )
            .map(Cow::Owned),
        }
    }
}

fn validate_question_text(text: &str) -> Result<(), Error> {
    if text.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::Question,
            crate::core::diagnostic::requirement("question", "nonblank text", "blank text"),
        ));
    }
    Ok(())
}

fn resolve_dynamic(
    record: &crate::core::AdmittedRecord,
    choices_field: &Pointer,
    none_of_the_above: Option<&ChoiceOption>,
) -> Result<Vec<ChoiceOption>, Error> {
    use unicode_normalization::UnicodeNormalization;

    let raw = record.record().raw_at(choices_field)?;
    let wire: Vec<crate::core::questions::OptionWire> =
        serde_json::from_str(raw.get()).map_err(|_| {
            Error::from_contract(
                Code::RecordInvalid,
                crate::core::diagnostic::requirement(
                    "choices_field",
                    "a JSON array of option strings or {\"name\", \"description\"} objects",
                    "malformed candidate list (contents redacted)",
                ),
            )
        })?;
    if wire.is_empty()
        && let Some(fallback) = none_of_the_above
    {
        return Ok(vec![fallback.clone()]);
    }
    let total = wire.len() + usize::from(none_of_the_above.is_some());
    if wire.is_empty()
        || !(crate::core::questions::MIN_CHOICES..=MAX_DYNAMIC_CHOICES).contains(&total)
    {
        return Err(Error::from_contract(
            Code::RecordInvalid,
            crate::core::diagnostic::requirement(
                "choices_field",
                &format!(
                    "{}..={MAX_DYNAMIC_CHOICES} options per record",
                    crate::core::questions::MIN_CHOICES
                ),
                &format!("{total} options"),
            ),
        ));
    }
    let mut options = Vec::with_capacity(total);
    for entry in wire {
        let option = ChoiceOption::try_from(entry)
            .map_err(|error| Error::from_contract(Code::RecordInvalid, error.to_string()))?;
        crate::core::ask::admit_dynamic_option(&option, "choices_field", true)?;
        options.push(option);
    }
    if let Some(fallback) = none_of_the_above {
        let fallback_nfc: String = fallback.label().nfc().collect();
        if options
            .iter()
            .any(|option| option.label().nfc().eq(fallback_nfc.chars()))
        {
            return Err(Error::from_contract(
                Code::RecordInvalid,
                crate::core::diagnostic::requirement(
                    "choices_field",
                    "candidate names distinct from none_of_the_above",
                    "a candidate colliding with none_of_the_above (contents redacted)",
                ),
            ));
        }
        options.push(fallback.clone());
    }
    if !crate::core::ask::distinct_labels(options.iter().map(ChoiceOption::label)) {
        return Err(Error::from_contract(
            Code::RecordInvalid,
            crate::core::diagnostic::requirement(
                "choices_field",
                "NFC-distinct option names",
                "repeated labels (contents redacted)",
            ),
        ));
    }
    Ok(options)
}

impl super::Function for Choose {
    fn try_asks_record(
        &self,
        record: &crate::core::AdmittedRecord,
        _limits: crate::core::Limits,
    ) -> Result<Vec<Ask>, Error> {
        let options = self.resolve_options(record)?;
        if options.len() == 1 {
            return Ok(Vec::new());
        }
        Ok(vec![Ask::Choice {
            instructions: super::evidence(record, &self.text),
            options: options.into_owned(),
        }])
    }

    #[expect(
        clippy::expect_used,
        reason = "validated choices have at least two options"
    )]
    fn read_record(
        context: crate::core::FunctionAnswers<'_, Self>,
        _limits: crate::core::Limits,
    ) -> Outcome {
        let question = context.question();
        let answers = context.answers();
        let options = match question.resolve_options(context.record()) {
            Ok(options) => options,
            Err(error) => return Outcome::Failed { error },
        };
        if let [only] = options.as_ref() {
            let p = crate::core::Probability::new(1.0);
            let detail = p.map(|prob| {
                let mut labels = std::collections::BTreeMap::new();
                labels.insert(only.label().to_owned(), prob);
                crate::core::Detail::Labels(labels)
            });
            return Outcome::Answered {
                answer: Answer::Label(only.label().to_owned()),
                p,
                detail,
            };
        }
        match super::single(answers) {
            Ok(answer) => {
                let (winner, p) = crate::core::ask::argmax(answer.probabilities());
                let option = options.get(winner).expect("decoded choice matches its ask");
                if question.threshold.verdict(p) == Verdict::Yes {
                    Outcome::Answered {
                        answer: Answer::Label(option.label().to_owned()),
                        p: Some(p),
                        detail: None,
                    }
                } else {
                    Outcome::Unsure { p, detail: None }
                }
            }
            Err(error) => Outcome::Failed { error },
        }
    }
}
