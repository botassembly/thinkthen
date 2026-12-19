//! Pure stateless whole-call deduplication keys, byte accounting and bounded cache.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::questions::{AnnotatableQuestion, Question};
use super::record::{AdmittedRecord, Record};
use super::records;
use super::row::{Answer, Detail, Outcome};
use super::{ChoiceOption, Code, Error};

/// Default maximum distinct keys retained in exact or default window mode.
pub(crate) const DEFAULT_MAX_DISTINCT_KEYS: usize = 100_000;

/// Default maximum live retained bytes across cached outcomes and buffered records (128 MiB).
pub(crate) const DEFAULT_MAX_RETAINED_BYTES: usize = 128 * 1024 * 1024;

/// Fixed per-entry overhead for key, hash map slot, and doubly-linked list node.
const CACHE_ENTRY_OVERHEAD: usize = 128;

/// Whole-call stateless deduplication mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distinct {
    /// Exact deduplication across the whole call; fails cleanly on limit overflow.
    Exact,
    /// Bounded-memory LRU window deduplication holding up to `capacity` distinct keys.
    Window(NonZeroUsize),
}

impl Distinct {
    /// Bounded-window mode with the default key capacity (`100_000`).
    #[expect(
        clippy::expect_used,
        reason = "the default distinct window size is a nonzero constant"
    )]
    #[must_use]
    pub fn window() -> Self {
        Self::Window(NonZeroUsize::new(DEFAULT_MAX_DISTINCT_KEYS).expect("nonzero window default"))
    }
}

impl serde::Serialize for Distinct {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Exact => serializer.serialize_str("exact"),
            Self::Window(size) => serializer.serialize_u64(size.get() as u64),
        }
    }
}

impl<'de> serde::Deserialize<'de> for Distinct {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Distinct;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("\"exact\", \"window\", or a positive integer window size")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "exact" => Ok(Distinct::Exact),
                    "window" => Ok(Distinct::window()),
                    _ => Err(E::unknown_variant(value, &["exact", "window"])),
                }
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                let size = usize::try_from(value)
                    .ok()
                    .and_then(NonZeroUsize::new)
                    .ok_or_else(|| {
                        E::invalid_value(
                            serde::de::Unexpected::Unsigned(value),
                            &"a positive integer window size",
                        )
                    })?;
                Ok(Distinct::Window(size))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                let Ok(unsigned) = u64::try_from(value) else {
                    return Err(E::invalid_value(
                        serde::de::Unexpected::Signed(value),
                        &"a positive integer window size",
                    ));
                };
                self.visit_u64(unsigned)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[allow(
    clippy::disallowed_types,
    reason = "schema derivation builds JSON metadata; distinct values remain typed"
)]
impl schemars::JsonSchema for Distinct {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Distinct".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "Whole-call stateless deduplication: \"exact\", \"window\", or a positive integer window size.",
            "anyOf": [
                {"type": "string", "enum": ["exact", "window"]},
                {"type": "integer", "minimum": 1}
            ]
        })
    }
}

/// Live key and retained-byte limits for stateless deduplication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DistinctLimits {
    pub(crate) max_keys: NonZeroUsize,
    pub(crate) max_bytes: NonZeroUsize,
}

impl Default for DistinctLimits {
    #[expect(
        clippy::expect_used,
        reason = "the default distinct key and byte limits are nonzero constants"
    )]
    fn default() -> Self {
        Self {
            max_keys: NonZeroUsize::new(DEFAULT_MAX_DISTINCT_KEYS).expect("nonzero keys"),
            max_bytes: NonZeroUsize::new(DEFAULT_MAX_RETAINED_BYTES).expect("nonzero bytes"),
        }
    }
}

/// Canonical SHA-256 identity of one record's exact disclosed ask inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DistinctKey([u8; 32]);

fn prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn hash_options(hasher: &mut Sha256, options: &[ChoiceOption]) {
    hasher.update((options.len() as u64).to_be_bytes());
    for option in options {
        prefixed(hasher, option.label().as_bytes());
        match option.description_text() {
            Some(description) => {
                hasher.update([1]);
                prefixed(hasher, description.as_bytes());
            }
            None => hasher.update([0]),
        }
    }
}

/// Compute the canonical dedup key over the exact disclosed ask inputs for `record`,
/// or `None` when the record fails local admission (such records never enter the cache).
#[must_use]
pub(crate) fn distinct_key(question: &Question, record: &Record) -> Option<DistinctKey> {
    let admitted = AdmittedRecord::new(record.clone()).ok()?;
    let mut hasher = Sha256::new();
    prefixed(&mut hasher, b"thinkthen-distinct-v1");
    match question {
        Question::Annotate(form) => {
            prefixed(&mut hasher, b"annotate");
            for (name, entry) in form.questions() {
                let pointer = entry.field_override().unwrap_or(form.field_pointer());
                let field_text = record.field_at(pointer).ok()?;
                prefixed(&mut hasher, name.as_bytes());
                prefixed(&mut hasher, pointer.to_string().as_bytes());
                prefixed(&mut hasher, field_text.as_bytes());
                if let AnnotatableQuestion::Choose(choose) = entry
                    && choose.is_dynamic()
                {
                    let member = AdmittedRecord::with_text_and_root(
                        field_text,
                        record.root_json().map(ToOwned::to_owned),
                    );
                    let options = choose.inner.resolve_options(&member).ok()?;
                    hasher.update([1]);
                    hash_options(&mut hasher, &options);
                } else {
                    hasher.update([0]);
                }
            }
        }
        Question::Choose(choose) if choose.is_dynamic() => {
            prefixed(&mut hasher, b"choose-dynamic");
            if let Some(image) = &admitted.record().image {
                prefixed(&mut hasher, b"image");
                prefixed(&mut hasher, image.reference().as_bytes());
            } else {
                prefixed(&mut hasher, b"field");
                prefixed(&mut hasher, choose.field_pointer().to_string().as_bytes());
                prefixed(&mut hasher, admitted.field().as_bytes());
            }
            let options = choose.inner.resolve_options(&admitted).ok()?;
            hash_options(&mut hasher, &options);
        }
        _ => {
            prefixed(&mut hasher, b"single");
            if let Some(image) = &admitted.record().image {
                prefixed(&mut hasher, b"image");
                prefixed(&mut hasher, image.reference().as_bytes());
            } else {
                prefixed(&mut hasher, b"field");
                prefixed(&mut hasher, question.field_pointer().to_string().as_bytes());
                prefixed(&mut hasher, admitted.field().as_bytes());
            }
        }
    }
    Some(DistinctKey(hasher.finalize().into()))
}

/// Conservative live heap byte estimate for one `core::Outcome` (including `Detail`).
#[must_use]
pub(crate) fn outcome_bytes(outcome: &Outcome) -> usize {
    let base = std::mem::size_of::<Outcome>();
    match outcome {
        Outcome::Answered { answer, detail, .. } => base
            .saturating_add(answer_bytes(answer))
            .saturating_add(detail.as_ref().map_or(0, detail_bytes)),
        Outcome::Unsure { detail, .. } => {
            base.saturating_add(detail.as_ref().map_or(0, detail_bytes))
        }
        Outcome::Failed { error } => base.saturating_add(error.message().len()),
    }
}

fn answer_bytes(answer: &Answer) -> usize {
    match answer {
        Answer::Bool(_) | Answer::Number(_) | Answer::Position(_) => 0,
        Answer::Label(label) => label.len(),
        Answer::Labels(labels) => labels
            .iter()
            .fold(0usize, |acc, s| acc.saturating_add(24 + s.len())),
        Answer::Span(None) => 0,
        Answer::Span(Some(span)) => span.text.len(),
        Answer::Names(names) => names.iter().fold(0usize, |acc, n| {
            acc.saturating_add(64 + n.kind.len() + n.text.len())
        }),
        Answer::Relations(relations) => relations.iter().fold(0usize, |acc, r| {
            acc.saturating_add(
                128 + r.relation.len()
                    + r.source.kind.len()
                    + r.source.text.len()
                    + r.target.kind.len()
                    + r.target.text.len(),
            )
        }),
        Answer::Annotations(entries) => entries.iter().fold(0usize, |acc, (k, v)| {
            acc.saturating_add(64 + k.len() + outcome_bytes(v))
        }),
    }
}

fn detail_bytes(detail: &Detail) -> usize {
    match detail {
        Detail::Levels(levels) => levels.len().saturating_mul(std::mem::size_of::<f64>()),
        Detail::Labels(labels) => labels
            .iter()
            .fold(0usize, |acc, (k, _)| acc.saturating_add(48 + k.len())),
        Detail::Recognize(recognize) => {
            let pieces = recognize.pieces.iter().fold(0usize, |acc, p| {
                let tags = p
                    .tags
                    .iter()
                    .fold(0usize, |t, (k, _)| t.saturating_add(48 + k.len()));
                acc.saturating_add(64 + p.text.len() + tags)
            });
            let names = recognize.names.iter().fold(0usize, |acc, n| {
                let kinds = n
                    .kinds
                    .iter()
                    .fold(0usize, |t, (k, _)| t.saturating_add(48 + k.len()));
                acc.saturating_add(64 + n.text.len() + kinds)
            });
            pieces.saturating_add(names)
        }
        Detail::Relate(relate) => {
            let names = relate.names.iter().fold(0usize, |acc, n| {
                acc.saturating_add(64 + n.kind.len() + n.text.len())
            });
            let pairs = relate.pairs.iter().fold(0usize, |acc, r| {
                acc.saturating_add(
                    128 + r.relation.len()
                        + r.source.kind.len()
                        + r.source.text.len()
                        + r.target.kind.len()
                        + r.target.text.len(),
                )
            });
            names.saturating_add(pairs)
        }
    }
}

/// Conservative live heap byte estimate for one prepared `core::Record`.
#[must_use]
pub(crate) fn record_bytes(record: &Record) -> usize {
    let field = match &record.field {
        Ok(text) => text.len(),
        Err(error) => error.message().len(),
    };
    let root = record.root_json().map_or(0, |raw| raw.get().len());
    let image = record.image.as_ref().map_or(0, |img| img.data().len());
    std::mem::size_of::<Record>()
        .saturating_add(field)
        .saturating_add(root)
        .saturating_add(image)
}

/// Conservative live heap byte estimate for one caller `records::Record`.
#[must_use]
pub(crate) fn input_record_bytes(record: &records::Record) -> usize {
    let (_, raw) = record.original();
    let id = match record.id() {
        Some(records::RecordId::String(text)) => text.len(),
        _ => 0,
    };
    let image = record.image_evidence().map_or(0, |img| img.data().len());
    std::mem::size_of::<records::Record>()
        .saturating_add(raw.len())
        .saturating_add(id)
        .saturating_add(image)
}

/// Which exact-mode distinct limit was exhausted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DistinctOverflow {
    /// Distinct key count limit reached.
    Keys {
        limit: usize,
        observed_keys: usize,
        observed_bytes: usize,
    },
    /// Unified live retained byte limit reached.
    Bytes {
        limit: usize,
        observed_keys: usize,
        observed_bytes: usize,
    },
}

impl DistinctOverflow {
    /// Format a clear, actionable `local.accounting` error naming the exhausted
    /// limit, observed usage, completed positions, and zero further requests sent.
    #[must_use]
    pub(crate) fn into_error(self, completed_positions: u64) -> Error {
        let positions = if completed_positions == 0 {
            "none".to_owned()
        } else {
            format!("1..={completed_positions}")
        };
        let message = match self {
            Self::Keys {
                limit,
                observed_keys,
                observed_bytes,
            } => format!(
                "exact distinct limit exceeded: max_distinct_keys ({limit} keys) reached (observed {observed_keys} distinct keys, {observed_bytes} bytes retained; completed positions: {positions}; no further requests sent); use --distinct-window <N> for bounded-memory deduplication"
            ),
            Self::Bytes {
                limit,
                observed_keys,
                observed_bytes,
            } => format!(
                "exact distinct limit exceeded: max_retained_bytes ({limit} bytes) reached (observed {observed_keys} distinct keys, {observed_bytes} bytes retained; completed positions: {positions}; no further requests sent); use --distinct-window <N> for bounded-memory deduplication"
            ),
        };
        Error::from_contract(Code::LocalAccounting, message)
    }
}

#[derive(Debug)]
struct Node {
    key: DistinctKey,
    outcome: Arc<Outcome>,
    bytes: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

/// O(1) safe slab-backed LRU / exact deduplication cache bounded by key count and live bytes.
#[derive(Debug)]
pub(crate) struct DistinctCache {
    mode: Distinct,
    max_keys: usize,
    max_bytes: usize,
    index: HashMap<DistinctKey, usize>,
    nodes: Vec<Option<Node>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    live_bytes: usize,
}

impl DistinctCache {
    /// Create an empty cache for `mode` bounded by `limits`.
    #[must_use]
    pub(crate) fn new(mode: Distinct, limits: DistinctLimits) -> Self {
        let max_keys = match mode {
            Distinct::Exact => limits.max_keys.get(),
            Distinct::Window(cap) => cap.get().min(limits.max_keys.get()),
        };
        Self {
            mode,
            max_keys,
            max_bytes: limits.max_bytes.get(),
            index: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
            live_bytes: 0,
        }
    }

    /// Number of distinct outcomes currently cached.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.index.len()
    }

    /// Live bytes currently held by cached `(key + Outcome + Detail)` entries.
    #[must_use]
    pub(crate) const fn bytes(&self) -> usize {
        self.live_bytes
    }

    /// Configured key ceiling.
    #[must_use]
    pub(crate) const fn max_keys(&self) -> usize {
        self.max_keys
    }

    /// Configured unified retained-byte ceiling.
    #[must_use]
    pub(crate) const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Look up `key`; in window mode, promote it to most-recently-used.
    pub(crate) fn get(&mut self, key: &DistinctKey) -> Option<Arc<Outcome>> {
        let idx = *self.index.get(key)?;
        if matches!(self.mode, Distinct::Window(_)) {
            self.move_to_front(idx);
        }
        self.nodes
            .get(idx)
            .and_then(Option::as_ref)
            .map(|node| node.outcome.clone())
    }

    /// Evict least-recently-used entries in window mode so `cache_bytes + buffered_bytes <= max_bytes`.
    pub(crate) fn evict_for_budget(&mut self, buffered_bytes: usize) {
        if !matches!(self.mode, Distinct::Window(_)) {
            return;
        }
        while self.live_bytes.saturating_add(buffered_bytes) > self.max_bytes {
            if !self.evict_lru() {
                break;
            }
        }
    }

    /// Insert a failure-free outcome into the cache, checking exact limits or evicting LRU in window mode.
    ///
    /// Outcomes containing any failure (including nested `annotate` failures) are silently skipped.
    pub(crate) fn insert(
        &mut self,
        key: DistinctKey,
        outcome: Arc<Outcome>,
        buffered_bytes: usize,
    ) -> Result<(), DistinctOverflow> {
        if outcome.has_failure() {
            return Ok(());
        }
        if let Some(&idx) = self.index.get(&key) {
            if matches!(self.mode, Distinct::Window(_)) {
                self.move_to_front(idx);
            }
            return Ok(());
        }
        let entry_bytes = CACHE_ENTRY_OVERHEAD.saturating_add(outcome_bytes(&outcome));
        match self.mode {
            Distinct::Exact => {
                if self.index.len() >= self.max_keys {
                    return Err(DistinctOverflow::Keys {
                        limit: self.max_keys,
                        observed_keys: self.index.len(),
                        observed_bytes: self.live_bytes.saturating_add(buffered_bytes),
                    });
                }
                let projected = self.live_bytes.saturating_add(entry_bytes);
                if projected > self.max_bytes {
                    return Err(DistinctOverflow::Bytes {
                        limit: self.max_bytes,
                        observed_keys: self.index.len(),
                        observed_bytes: projected.saturating_add(buffered_bytes),
                    });
                }
                self.insert_front(key, outcome, entry_bytes);
                Ok(())
            }
            Distinct::Window(_) => {
                if entry_bytes > self.max_bytes {
                    return Ok(());
                }
                while self.index.len() >= self.max_keys
                    || self
                        .live_bytes
                        .saturating_add(entry_bytes)
                        .saturating_add(buffered_bytes)
                        > self.max_bytes
                {
                    if !self.evict_lru() {
                        break;
                    }
                }
                if self.index.len() < self.max_keys
                    && self
                        .live_bytes
                        .saturating_add(entry_bytes)
                        .saturating_add(buffered_bytes)
                        <= self.max_bytes
                {
                    self.insert_front(key, outcome, entry_bytes);
                }
                Ok(())
            }
        }
    }

    fn insert_front(&mut self, key: DistinctKey, outcome: Arc<Outcome>, bytes: usize) {
        let old_head = self.head;
        let node = Node {
            key,
            outcome,
            bytes,
            prev: None,
            next: old_head,
        };
        let idx = if let Some(slot) = self.free.pop() {
            if let Some(target) = self.nodes.get_mut(slot) {
                *target = Some(node);
            }
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(node));
            slot
        };
        if let Some(head_idx) = old_head
            && let Some(Some(head_node)) = self.nodes.get_mut(head_idx)
        {
            head_node.prev = Some(idx);
        }
        self.head = Some(idx);
        if self.tail.is_none() {
            self.tail = Some(idx);
        }
        self.index.insert(key, idx);
        self.live_bytes = self.live_bytes.saturating_add(bytes);
    }

    fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        let Some(Some(node)) = self.nodes.get(idx) else {
            return;
        };
        let prev = node.prev;
        let next = node.next;
        if let Some(prev_idx) = prev
            && let Some(Some(prev_node)) = self.nodes.get_mut(prev_idx)
        {
            prev_node.next = next;
        }
        if let Some(next_idx) = next
            && let Some(Some(next_node)) = self.nodes.get_mut(next_idx)
        {
            next_node.prev = prev;
        } else if self.tail == Some(idx) {
            self.tail = prev;
        }
        let old_head = self.head;
        if let Some(head_idx) = old_head
            && let Some(Some(head_node)) = self.nodes.get_mut(head_idx)
        {
            head_node.prev = Some(idx);
        }
        if let Some(Some(node)) = self.nodes.get_mut(idx) {
            node.prev = None;
            node.next = old_head;
        }
        self.head = Some(idx);
        if self.tail.is_none() {
            self.tail = Some(idx);
        }
    }

    fn evict_lru(&mut self) -> bool {
        let Some(tail_idx) = self.tail else {
            return false;
        };
        let Some(node) = self.nodes.get_mut(tail_idx).and_then(Option::take) else {
            return false;
        };
        self.tail = node.prev;
        if let Some(prev_idx) = node.prev {
            if let Some(Some(prev_node)) = self.nodes.get_mut(prev_idx) {
                prev_node.next = None;
            }
        } else {
            self.head = None;
        }
        self.index.remove(&node.key);
        self.live_bytes = self.live_bytes.saturating_sub(node.bytes);
        self.free.push(tail_idx);
        true
    }
}
