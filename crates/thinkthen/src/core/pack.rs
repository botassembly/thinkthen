//! The packer: it groups records into requests and reads each reply into rows.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::core::adapter::{Adapter, Reply, State};
use crate::core::ask::{Ask, AskAnswer};
use crate::core::error::{Error, ErrorKind};
use crate::core::image::Image;
use crate::core::record::{AdmittedRecord, Id, Record};
use crate::core::row::{Outcome, Row};
use crate::core::{Function, FunctionAnswers};

const DEFAULT_STATE: State<'static> = State {
    text: crate::core::ask::DEFAULT_STATE,
    image: None,
};

/// Request body bytes per billed input token: Jev 1.14 billed about 0.24
/// tokens per character in the 0875 check recorded in the Jev ledger.
const BYTES_PER_TOKEN: usize = 4;

/// One ask's identity: SHA-256 over the length-prefixed adapter, address,
/// model, state and wire question. Its neighbors never change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct AskKey([u8; 32]);

/// Writes `field` after its length, so no two field lists give the same bytes.
fn prefixed(field: &[u8], mut write: impl FnMut(&[u8])) {
    write(&(field.len() as u64).to_be_bytes());
    write(field);
}

/// Groups records into bounded batches whose rounds can span requests.
#[derive(Debug)]
pub(crate) struct Packer<F: Function> {
    question: Arc<F>,
    adapter: Adapter,
    batch: NonZeroUsize,
    limits: crate::core::Limits,
    empty_len: usize,
    seed: Vec<u8>,
    position: usize,
    open: Chunk<F>,
}

impl<F: Function> Packer<F> {
    /// A packer for `adapter` at `address` asking `model`, closing each request
    /// at `batch` records or at the selected backend model limits.
    #[must_use]
    pub(crate) fn new(
        question: Arc<F>,
        adapter: Adapter,
        address: &str,
        model: &str,
        batch: NonZeroUsize,
        limits: crate::core::Limits,
        identity: String,
    ) -> Self {
        let mut seed = Vec::new();
        for field in [adapter.path(), address, model] {
            prefixed(field.as_bytes(), |part| seed.extend_from_slice(part));
        }
        let empty_len = adapter.empty_len(DEFAULT_STATE, model);
        Self {
            adapter,
            batch,
            limits,
            empty_len,
            seed,
            position: 0,
            open: Chunk::new(
                question.clone(),
                adapter,
                limits,
                model.to_owned(),
                empty_len,
                identity,
            ),
            question,
        }
    }

    /// Add `record`, asked by `ask`. Returns the request it closes, if any.
    ///
    /// A record whose question alone passes the byte limit fails with
    /// `record.too-large` and sends nothing.
    pub(crate) fn push(&mut self, record: Record) -> Option<Chunk<F>> {
        self.position += 1;
        let id = record.id.clone().unwrap_or(Id::position(self.position));
        let record = AdmittedRecord::new(record);
        let question = self.question.clone();
        let limits = self.limits;
        self.push_round(id, record, Vec::new(), |record| {
            question.try_asks_record(record, limits)
        })
    }

    fn push_round(
        &mut self,
        id: Id,
        record: Result<AdmittedRecord, Error>,
        history: Vec<Result<AskAnswer, Error>>,
        asks: impl FnOnce(&AdmittedRecord) -> Result<Vec<Ask>, Error>,
    ) -> Option<Chunk<F>> {
        let mut once = false;
        let entry = record.as_ref().map_err(Clone::clone).and_then(|record| {
            let asks = asks(record)?;
            let asks = match self.text_once(record, &asks) {
                Some(single) => {
                    once = true;
                    single
                }
                None => asks,
            };
            let prepared = asks
                .into_iter()
                .enumerate()
                .map(|(position, ask)| self.prepare(ask, record, &history, position))
                .collect::<Vec<_>>();
            let mut state_lengths = HashMap::new();
            // A byte-oversized ask prevents the record's whole round from sending.
            for (ask, question, _, _) in prepared.iter().flatten() {
                let state = State {
                    text: ask.state(),
                    image: record.record().image.as_ref(),
                };
                let empty_len = *state_lengths
                    .entry(state.text)
                    .or_insert_with(|| self.adapter.empty_len(state, &self.open.model));
                self.validate_size(empty_len, question, state.request_limit(self.limits))?;
            }
            Ok(prepared)
        });
        let mut extra = 0;
        let mut added = std::collections::HashSet::new();
        if let (Ok(questions), false) = (&entry, once) {
            for (_, question, key, _) in questions.iter().flatten() {
                if !self.open.slots.contains_key(key) && added.insert(*key) {
                    extra += self
                        .adapter
                        .entry_len(self.open.questions.len() + added.len() - 1, question);
                }
            }
        }
        let state_changed = !once
            && entry
                .as_ref()
                .ok()
                .and_then(|asks| {
                    asks.iter().flatten().next().map(|(ask, _, _, _)| State {
                        text: ask.state(),
                        image: record.as_ref().ok().and_then(|r| r.record().image.as_ref()),
                    })
                })
                .zip(self.open.shared().last().map(EncodedAsk::state))
                .is_some_and(|(next, held)| next != held);
        let full = state_changed
            || self.open.entries.len() == self.batch.get()
            || self.open.len + extra > self.open.request_limit()
            || self
                .limits
                .questions
                .is_some_and(|limit| self.open.questions.len() + added.len() > limit.get());
        let closed = (full && !self.open.entries.is_empty()).then(|| self.take());
        self.open.add(id, record, entry, once);
        if let Some(entry) = self.open.entries.last_mut() {
            entry.3 = history;
        }
        closed
    }

    /// The last open request, if it holds any record.
    #[must_use]
    pub(crate) fn finish(mut self) -> Option<Chunk<F>> {
        self.flush()
    }
    pub(crate) fn flush(&mut self) -> Option<Chunk<F>> {
        (!self.open.entries.is_empty()).then(|| self.take())
    }
    pub(crate) fn flush_full(&mut self) -> Option<Chunk<F>> {
        (self.open.entries.len() == self.batch.get()).then(|| self.take())
    }

    fn prepare(
        &self,
        ask: Ask,
        record: &AdmittedRecord,
        history: &[Result<AskAnswer, Error>],
        position: usize,
    ) -> Prepared {
        let question = self.adapter.question(&ask, self.limits)?;
        let mut hasher = Sha256::new();
        hasher.update(&self.seed);
        prefixed(ask.state().as_bytes(), |part| hasher.update(part));
        if let Some(image) = &record.record().image {
            prefixed(image.reference().as_bytes(), |part| hasher.update(part));
        }
        prefixed(question.get().as_bytes(), |part| hasher.update(part));
        let stub_key = F::stub_key(
            FunctionAnswers::new(&self.question, record, history),
            &self.open.identity,
            self.limits,
            position,
        );
        Ok((ask, question, AskKey(hasher.finalize().into()), stub_key))
    }

    /// The record's asks with its text sent once as the request state, when they
    /// all quote the same text and that costs less than quoting it in each,
    /// counting the backend's charge for the record's own request.
    fn text_once(&self, record: &AdmittedRecord, asks: &[Ask]) -> Option<Vec<Ask>> {
        let charge = self.limits.request_tokens?;
        if asks.len() < 2 || record.record().image.is_some() {
            return None;
        }
        let mut text = None;
        let mut once = Vec::with_capacity(asks.len());
        for ask in asks {
            let (quoted, single) = crate::core::function::unquoted(ask.clone())?;
            if *text.get_or_insert_with(|| quoted.clone()) != quoted {
                return None;
            }
            once.push(single);
        }
        let text = text?;
        let bytes = |asks: &[Ask]| -> Option<usize> {
            asks.iter()
                .enumerate()
                .map(|(place, ask)| {
                    let question = self.adapter.question(ask, self.limits).ok()?;
                    Some(self.adapter.entry_len(place + 1, &question))
                })
                .sum()
        };
        let state = State {
            text: &text,
            image: None,
        };
        let single = charge
            .saturating_mul(BYTES_PER_TOKEN)
            .saturating_add(self.adapter.empty_len(state, &self.open.model))
            .saturating_add(bytes(&once)?);
        (single < bytes(asks)?).then_some(once)
    }

    fn validate_size(
        &self,
        empty_len: usize,
        question: &RawValue,
        limit: usize,
    ) -> Result<(), Error> {
        if empty_len + self.adapter.entry_len(0, question) > limit {
            return Err(Error::new(
                ErrorKind::BackendLimit,
                format!(
                    "the record's question is larger than the backend request limit of {limit} bytes"
                ),
            ));
        }
        Ok(())
    }

    fn take(&mut self) -> Chunk<F> {
        let fresh = Chunk::new(
            self.question.clone(),
            self.adapter,
            self.limits,
            self.open.model.clone(),
            self.empty_len,
            self.open.identity.clone(),
        );
        std::mem::replace(&mut self.open, fresh)
    }
}

/// What a record asks: the slot of its question and its ask, or why it asks nothing.
type Asked = Result<Vec<Result<(AskKey, usize, Ask, [u8; 32]), Error>>, Error>;
type Prepared = Result<(Ask, Box<RawValue>, AskKey, [u8; 32]), Error>;
type Entry = (
    Id,
    Result<AdmittedRecord, Error>,
    Asked,
    Vec<Result<AskAnswer, Error>>,
);

#[derive(Debug)]
struct EncodedAsk {
    text: std::sync::Arc<str>,
    image: Option<Image>,
    body: Box<RawValue>,
    /// Its record's text goes once, as the state of the record's own request.
    once: bool,
}

impl EncodedAsk {
    fn state(&self) -> State<'_> {
        State {
            text: &self.text,
            image: self.image.as_ref(),
        }
    }
}

/// An ordered record group and the distinct questions in its current round.
#[derive(Debug)]
pub(crate) struct Chunk<F: Function> {
    question: Arc<F>,
    identity: String,
    adapter: Adapter,
    limits: crate::core::Limits,
    model: String,
    entries: Vec<Entry>,
    questions: Vec<EncodedAsk>,
    slots: HashMap<AskKey, usize>,
    len: usize,
}

impl<F: Function> Chunk<F> {
    fn new(
        question: Arc<F>,
        adapter: Adapter,
        limits: crate::core::Limits,
        model: String,
        len: usize,
        identity: String,
    ) -> Self {
        Self {
            question,
            identity,
            adapter,
            limits,
            model,
            entries: Vec::new(),
            questions: Vec::new(),
            slots: HashMap::new(),
            len,
        }
    }

    /// Add one record. A question this request already asks is asked once.
    fn add(
        &mut self,
        id: Id,
        field: Result<AdmittedRecord, Error>,
        entry: Result<Vec<Prepared>, Error>,
        once: bool,
    ) {
        let image = field
            .as_ref()
            .ok()
            .and_then(|record| record.record().image.as_ref());
        let entry = entry.map(|asks| {
            asks.into_iter()
                .map(|ask| {
                    ask.map(|(ask, question, key, stub_key)| {
                        let slot = *self.slots.entry(key).or_insert_with(|| {
                            let encoded = EncodedAsk {
                                text: ask.shared_state(),
                                image: image.cloned(),
                                body: question,
                                once,
                            };
                            if !once {
                                if !self.questions.iter().any(|held| !held.once) && image.is_some()
                                {
                                    self.len = self.adapter.empty_len(encoded.state(), &self.model);
                                }
                                self.len +=
                                    self.adapter.entry_len(self.questions.len(), &encoded.body);
                            }
                            self.questions.push(encoded);
                            self.questions.len() - 1
                        });
                        (key, slot, ask, stub_key)
                    })
                })
                .collect()
        });
        self.entries.push((id, field, entry, Vec::new()));
    }

    /// The questions that share requests, without those sending their text once.
    fn shared(&self) -> impl DoubleEndedIterator<Item = &EncodedAsk> {
        self.questions.iter().filter(|question| !question.once)
    }

    fn request_limit(&self) -> usize {
        self.shared()
            .last()
            .map_or(DEFAULT_STATE, EncodedAsk::state)
            .request_limit(self.limits)
    }

    /// This request's records, to fail if a spent request allowance refuses it.
    pub(crate) fn unasked(&self) -> Unasked {
        Unasked(
            self.entries
                .iter()
                .map(|(id, record, entry, _)| {
                    let own = entry.as_ref().err().or_else(|| record.as_ref().err());
                    (id.clone(), own.cloned())
                })
                .collect(),
        )
    }

    /// Bounded wire requests for this round, retaining their original answer slots.
    /// Questions that share requests come first; each text sent once has its own.
    #[must_use]
    pub(crate) fn requests(&self) -> Vec<Request<'_>> {
        let slots = self.questions.iter().enumerate();
        let ordered = slots
            .clone()
            .filter(|(_, question)| !question.once)
            .chain(slots.filter(|(_, question)| question.once));
        let mut requests = Vec::new();
        let mut group: Vec<(usize, &EncodedAsk)> = Vec::new();
        let mut state = DEFAULT_STATE;
        let mut len = 0;
        for (slot, question) in ordered {
            let next_state = question.state();
            let extra = self.adapter.entry_len(group.len(), &question.body);
            if !group.is_empty()
                && (state != next_state
                    || len + extra > state.request_limit(self.limits)
                    || self
                        .limits
                        .questions
                        .is_some_and(|max| group.len() == max.get()))
            {
                requests.push(self.request(std::mem::take(&mut group)));
            }
            if group.is_empty() {
                state = next_state;
                len = self.adapter.empty_len(state, &self.model);
            }
            len += self.adapter.entry_len(group.len(), &question.body);
            group.push((slot, question));
        }
        if !group.is_empty() {
            requests.push(self.request(group));
        }
        requests
    }

    fn request<'a>(&'a self, questions: Vec<(usize, &'a EncodedAsk)>) -> Request<'a> {
        Request {
            adapter: self.adapter,
            model: &self.model,
            state: questions
                .first()
                .map_or(DEFAULT_STATE, |(_, question)| question.state()),
            questions,
        }
    }

    /// Finish a round whose next asks are empty. Only this module can finish rows.
    fn read(self) -> Vec<Row> {
        self.entries
            .into_iter()
            .map(|(id, record, entry, history)| {
                let outcome = entry
                    .and(record)
                    .map(|record| {
                        F::read_record(
                            FunctionAnswers::new(&self.question, &record, &history),
                            self.limits,
                        )
                    })
                    .unwrap_or_else(|error| Outcome::Failed { error });
                Row::new(id, outcome)
            })
            .collect()
    }

    /// Match every request reply, then return rows or prepare the next round.
    pub(crate) fn advance(
        self,
        replies: Vec<RequestAnswers>,
        address: &str,
        batch: NonZeroUsize,
    ) -> Vec<NextRound<F>> {
        let mut packer = Packer::new(
            self.question.clone(),
            self.adapter,
            address,
            &self.model,
            batch,
            self.limits,
            self.identity.clone(),
        );
        let mut chunks = Vec::new();
        for (id, record, entry, mut history) in self.entries {
            let asks = entry.and_then(|asks| {
                history.extend(asks.into_iter().map(|ask| {
                    ask.and_then(|(_, slot, ask, stub_key)| {
                        let reply = replies
                            .iter()
                            .find(|reply| reply.slots.contains(&slot))
                            .ok_or_else(|| {
                                Error::new(
                                    ErrorKind::Reply,
                                    "the round is missing a request answer",
                                )
                            })?;
                        match &reply.reply {
                            Ok(answer) => answer.read(
                                reply
                                    .slots
                                    .iter()
                                    .position(|held| *held == slot)
                                    .ok_or_else(|| {
                                        Error::new(
                                            ErrorKind::Reply,
                                            "the round is missing an answer slot",
                                        )
                                    })?,
                                &ask,
                                &stub_key,
                            ),
                            Err(error) => Err(error.clone()),
                        }
                    })
                }));
                let record = record.as_ref().map_err(Clone::clone)?;
                F::followup_record(
                    FunctionAnswers::new(&self.question, record, &history),
                    self.limits,
                )
            });
            if let Some(chunk) = packer.push_round(id, record, history, |_| asks) {
                chunks.push(chunk);
            }
        }
        if let Some(chunk) = packer.finish() {
            chunks.push(chunk);
        }
        chunks
            .into_iter()
            .map(|chunk| {
                if chunk.questions.is_empty() {
                    NextRound::Ready(chunk.read())
                } else {
                    NextRound::Pending(chunk)
                }
            })
            .collect()
    }
}

/// The records of a request a spent request allowance may refuse.
#[derive(Debug)]
pub(crate) struct Unasked(Vec<(Id, Option<Error>)>);

impl Unasked {
    /// A failed row for each record: its own failure, or else `refusal`.
    pub(crate) fn rows(self, refusal: &Error) -> Vec<Row> {
        self.0
            .into_iter()
            .map(|(id, own)| {
                let error = own.unwrap_or_else(|| refusal.clone());
                Row::new(id, Outcome::Failed { error })
            })
            .collect()
    }
}

/// One bounded request whose answer slots belong to its original round.
#[derive(Debug)]
pub(crate) struct Request<'a> {
    adapter: Adapter,
    model: &'a str,
    state: State<'a>,
    questions: Vec<(usize, &'a EncodedAsk)>,
}

impl<'a> Request<'a> {
    /// Encode this request for its adapter.
    #[must_use]
    pub(crate) fn body(&self) -> Vec<u8> {
        let questions: Vec<_> = self
            .questions
            .iter()
            .map(|(_, question)| question.body.as_ref())
            .collect();
        self.adapter.encode(self.state, self.model, &questions)
    }

    pub(crate) fn image_header(&self) -> Option<(&'static str, &'static str)> {
        self.adapter.image_header(self.state)
    }

    /// Split a refused request once when it holds more than one question.
    #[must_use]
    pub(crate) fn split(&self) -> Option<(Self, Self)> {
        if self.questions.len() < 2 {
            return None;
        }
        let middle = self.questions.len() / 2;
        let (left, right) = self.questions.split_at(middle);
        Some((
            Self {
                questions: left.to_vec(),
                adapter: self.adapter,
                model: self.model,
                state: self.state,
            },
            Self {
                questions: right.to_vec(),
                adapter: self.adapter,
                model: self.model,
                state: self.state,
            },
        ))
    }

    /// Answer from the built-in deterministic provider without I/O.
    #[must_use]
    pub(crate) fn stub_answer(&self) -> RequestAnswers {
        RequestAnswers {
            slots: self.slots(),
            reply: Ok(Reply::Stub),
        }
    }

    /// Decode a reply while preserving the original round's answer slots.
    pub(crate) fn answered(&self, reply: Result<Vec<u8>, Error>) -> RequestAnswers {
        RequestAnswers {
            slots: self.slots(),
            reply: reply.and_then(|body| self.adapter.decode(&body, self.questions.len())),
        }
    }

    fn slots(&self) -> Vec<usize> {
        self.questions.iter().map(|(slot, _)| *slot).collect()
    }
}

/// A decoded request, bound to the slots that produced it.
#[derive(Debug)]
pub(crate) struct RequestAnswers {
    slots: Vec<usize>,
    reply: Result<Reply, Error>,
}

impl RequestAnswers {
    pub(crate) fn failure(&self) -> Option<&Error> {
        self.reply.as_ref().err()
    }
}

/// The original question's next request, or its finished rows.
#[derive(Debug)]
pub(crate) enum NextRound<F: Function> {
    /// This record group has finished every dependent round.
    Ready(Vec<Row>),
    /// This record group has another request to send.
    Pending(Chunk<F>),
}
