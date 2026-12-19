//! One driver maps admitted questions onto the existing bounded worker engine.
use crate::contract_request::ExecutionOptions;
use crate::core::{
    self,
    records::{Record, RecordId},
    results::{self, AnyRow, Outcome, Row, Source},
};
use crate::engine::{DistinctRecord, RecordEvent};
use crate::{Engine, Error, OffsetUnit, Question, questions};
use std::collections::{BTreeMap, VecDeque};
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex, PoisonError};

fn effective_max_asks(
    engine: &Engine,
    question: &Question,
    requested: Option<NonZeroUsize>,
) -> Option<NonZeroUsize> {
    if engine.governed {
        let governed = core::governed_max_asks(question);
        Some(requested.map_or(governed, |limit| limit.min(governed)))
    } else {
        requested
    }
}

pub(super) fn drive(
    engine: &Engine,
    question: &Question,
    name: Option<&str>,
    records: impl Iterator<Item = RecordEvent<Record>> + Send + 'static,
    offsets: OffsetUnit,
    options: ExecutionOptions,
    mut sink: impl FnMut(Result<AnyRow, Error>),
) -> Result<(), Error> {
    let source = source(engine, question, name)?;
    let max_asks_per_record = effective_max_asks(engine, question, options.max_asks_per_record);
    let context = Context {
        question,
        offsets,
        distinct: options.distinct,
        max_asks_per_record,
    };
    macro_rules! emit {
        ($variant:ident,$q:ident) => {
            ordinary(
                engine,
                Arc::new($q.inner.clone()),
                records,
                &context,
                |r| {
                    Row::<questions::$variant>::from_outcome(
                        r.position,
                        r.id,
                        source.clone(),
                        r.outcome,
                    )
                    .map(|row| AnyRow::$variant(row.with_original(r.original)))
                    .map(Some)
                },
                &mut sink,
            )
        };
    }
    match question {
        Question::Decide(q) => emit!(Decide, q),
        Question::Filter(q) => emit!(Filter, q),
        Question::Choose(q) => ordinary(
            engine,
            Arc::new(q.clone()),
            records,
            &context,
            |r| {
                Row::<questions::Choose>::from_outcome(r.position, r.id, source.clone(), r.outcome)
                    .map(|row| AnyRow::Choose(row.with_original(r.original)))
                    .map(Some)
            },
            &mut sink,
        ),
        Question::Tag(q) => emit!(Tag, q),
        Question::Score(q) => emit!(Score, q),
        Question::Find(q) => emit!(Find, q),
        Question::Recognize(q) => emit!(Recognize, q),
        Question::Relate(q) => emit!(Relate, q),
        Question::Annotate(q) => {
            let members = q
                .questions()
                .iter()
                .map(|(name, entry)| {
                    Ok((
                        name.clone(),
                        core::ToolboxQuestion::admitted(
                            entry.execution(),
                            entry.field_override().unwrap_or(q.field_pointer()).clone(),
                            stub_identity(&entry.as_question())?,
                        ),
                    ))
                })
                .collect::<Result<_, Error>>()?;
            let execution =
                core::Annotate::new(&core::Toolbox::admitted(members)).complete_choices();
            ordinary(
                engine,
                Arc::new(execution),
                records,
                &context,
                |r| annotation(q, r, &source).map(Some),
                &mut sink,
            )
        }
        Question::Rank(q) => rank(
            engine,
            q,
            question,
            records,
            offsets,
            max_asks_per_record,
            &source,
            &mut sink,
        ),
    }
}
// A stub answer depends on question content and already selected field.
// A selector or execution name cannot change the same question's answer.
fn stub_identity(question: &Question) -> Result<String, Error> {
    identity(&question.without_field(), None)
}
pub(crate) fn source(
    engine: &Engine,
    question: &Question,
    name: Option<&str>,
) -> Result<Source, Error> {
    Ok(Source {
        name: name.map(str::to_owned),
        question_identity: identity(question, name)?,
        backend: engine.backend().backend_name(),
        model: engine.backend().model().to_owned(),
        service_identity: Some(engine.backend().service_identity()),
        routine_id: None,
        routine_hash: None,
    })
}

pub(crate) fn identity(question: &Question, name: Option<&str>) -> Result<String, Error> {
    hash_identity(&(name, question.applied()))
}

pub(crate) fn hash_identity(value: &impl serde::Serialize) -> Result<String, Error> {
    use sha2::{Digest, Sha256};
    serde_json::to_vec(value)
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .map_err(|_| results::mismatch())
}
struct Evaluated {
    position: NonZeroU64,
    id: Option<RecordId>,
    outcome: core::Outcome,
    original: Option<Record>,
}
struct Context<'a> {
    question: &'a Question,
    offsets: OffsetUnit,
    distinct: Option<crate::Distinct>,
    max_asks_per_record: Option<NonZeroUsize>,
}
fn ordinary<F: core::Function>(
    engine: &Engine,
    execution: Arc<F>,
    records: impl Iterator<Item = RecordEvent<Record>> + Send + 'static,
    context: &Context<'_>,
    mut convert: impl FnMut(Evaluated) -> Result<Option<AnyRow>, Error>,
    sink: &mut impl FnMut(Result<AnyRow, Error>),
) -> Result<(), Error> {
    let Context {
        question,
        offsets,
        distinct,
        max_asks_per_record,
    } = *context;
    // A kept thread reads the records, so what it needs of the question is owned.
    let metadata = Arc::new(Mutex::new(VecDeque::<(
        NonZeroU64,
        Option<RecordId>,
        core::Record,
        Option<Record>,
    )>::new()));
    let read = metadata.clone();
    let pointer = if matches!(question, Question::Annotate(_)) {
        &core::record::ROOT_POINTER
    } else {
        question.field_pointer()
    }
    .clone();
    let retain_root = question.retains_root();
    let image_admission = question
        .check_image()
        .and_then(|()| engine.backend().check_image());
    let mut ordinal = 0_u64;
    let mut failure = None;
    let on_row = |row: Result<core::Row, Error>| {
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                failure.get_or_insert_with(|| error.clone());
                sink(Err(error));
                return;
            }
        };
        let Some((position, id, record, original)) = metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
        else {
            failure = Some(results::mismatch());
            return;
        };
        let outcome = row.outcome().clone();
        match convert(Evaluated {
            position,
            id,
            outcome,
            original,
        }) {
            Ok(Some(mut row)) => {
                if let Question::Annotate(q) = question {
                    results::offsets::project_form(
                        &mut row,
                        |name| {
                            let entry = q.questions().get(name)?;
                            record
                                .field_at(entry.field_override().unwrap_or(q.field_pointer()))
                                .ok()
                        },
                        offsets,
                    );
                } else if let Ok(text) = &record.field {
                    results::offsets::project(&mut row, text, offsets);
                }
                sink(Ok(row));
            }
            Ok(None) => {}
            Err(error) => {
                failure = Some(error.clone());
                sink(Err(error));
                engine.cancel.cancel();
            }
        }
    };
    let result = if let Some(mode) = distinct {
        let owned_question = question.clone();
        let records = records.map(move |event| {
            event.map(|record| {
                ordinal = ordinal.saturating_add(1);
                let prepared = match (&image_admission, record.image_evidence()) {
                    (Err(error), Some(_)) => core::Record::failed(error.clone()),
                    _ if retain_root => record.prepare_with_root(&pointer),
                    _ => record.prepare(&pointer),
                };
                let key = core::distinct_key(&owned_question, &prepared);
                let retained_bytes = core::input_record_bytes(&record)
                    .saturating_add(core::record_bytes(&prepared).saturating_mul(2));
                read.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back((
                        NonZeroU64::new(ordinal).unwrap_or(NonZeroU64::MIN),
                        record.id().cloned(),
                        prepared.clone(),
                        Some(record),
                    ));
                DistinctRecord {
                    record: prepared,
                    key,
                    retained_bytes,
                }
            })
        });
        engine.call_parallel_distinct(
            execution,
            records,
            on_row,
            stub_identity(question)?,
            max_asks_per_record,
            mode,
        )
    } else {
        let records = records.map(move |event| {
            event.map(|record| {
                ordinal = ordinal.saturating_add(1);
                let prepared = match (&image_admission, record.image_evidence()) {
                    (Err(error), Some(_)) => core::Record::failed(error.clone()),
                    _ if retain_root => record.prepare_with_root(&pointer),
                    _ => record.prepare(&pointer),
                };
                read.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back((
                        NonZeroU64::new(ordinal).unwrap_or(NonZeroU64::MIN),
                        record.id().cloned(),
                        prepared.clone(),
                        Some(record),
                    ));
                prepared
            })
        });
        engine.call_parallel(
            execution,
            records,
            on_row,
            stub_identity(question)?,
            max_asks_per_record,
        )
    };
    failure.map_or(result, Err)
}
fn annotation(
    question: &questions::Annotate,
    row: Evaluated,
    source: &Source,
) -> Result<AnyRow, Error> {
    if let core::Outcome::Answered {
        answer: core::Answer::Annotations(entries),
        ..
    } = row.outcome
    {
        let answers = entries
            .into_iter()
            .map(|(name, outcome)| {
                let member = question
                    .questions()
                    .get(&name)
                    .ok_or_else(results::mismatch)?;
                Ok((name, member.entry(outcome)?))
            })
            .collect::<Result<results::Annotations, Error>>()?;
        Ok(AnyRow::Annotate(
            Row::new(
                row.position,
                row.id,
                source.clone(),
                Outcome::Answered {
                    answer: answers,
                    probability: None,
                    detail: None,
                },
            )
            .with_original(row.original),
        ))
    } else {
        Row::<questions::Annotate>::from_outcome(row.position, row.id, source.clone(), row.outcome)
            .map(|value| AnyRow::Annotate(value.with_original(row.original)))
    }
}
#[expect(
    clippy::too_many_arguments,
    reason = "internal rank driver forwards call options without extra allocation"
)]
fn rank(
    engine: &Engine,
    q: &questions::Rank,
    question: &Question,
    records: impl Iterator<Item = RecordEvent<Record>> + Send + 'static,
    offsets: OffsetUnit,
    max_asks_per_record: Option<NonZeroUsize>,
    source: &Source,
    sink: &mut impl FnMut(Result<AnyRow, Error>),
) -> Result<(), Error> {
    let mut successful = BTreeMap::new();
    let mut failed = Vec::new();
    ordinary(
        engine,
        Arc::new(q.inner.clone()),
        records,
        &Context {
            question,
            offsets,
            distinct: None,
            max_asks_per_record,
        },
        |row| {
            if let core::Outcome::Answered {
                answer: core::Answer::Number(metric),
                ..
            } = &row.outcome
            {
                successful.insert(
                    (
                        std::cmp::Reverse(metric.to_bits() & !(1_u64 << 63)),
                        row.position,
                    ),
                    row,
                );
                if q.top.is_some_and(|top| successful.len() > top.get()) {
                    successful.pop_last();
                }
            } else {
                failed.push(row);
            }
            Ok(None)
        },
        &mut |row| {
            if let Err(error) = row {
                sink(Err(error));
            }
        },
    )?;
    for (index, mut row) in successful.into_values().enumerate() {
        if let core::Outcome::Answered { answer, .. } = &mut row.outcome {
            *answer = core::Answer::Position(index + 1);
        }
        sink(
            Row::<questions::Rank>::from_outcome(row.position, row.id, source.clone(), row.outcome)
                .map(|value| AnyRow::Rank(value.with_original(row.original))),
        );
    }
    for row in failed {
        sink(
            Row::<questions::Rank>::from_outcome(row.position, row.id, source.clone(), row.outcome)
                .map(|value| AnyRow::Rank(value.with_original(row.original))),
        );
    }
    Ok(())
}
