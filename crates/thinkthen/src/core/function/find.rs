//! Find the line or sentence that best answers a question, with bounded
//! two-stage hierarchical windowing when a document exceeds single-request limits.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::core::{
    Answer, Ask, ChoiceOption, Code, Detail, Error, ErrorKind, Outcome, Probability, Threshold,
    Verdict,
};

/// Single-stage option ceiling (excluding `none`), below the 255 HTTP 422 wall.
const SINGLE_STAGE_MAX_UNITS: usize = 200;

/// Units per overlapping Stage-1 window.
const WINDOW_SIZE: usize = 12;

/// Unit overlap between consecutive Stage-1 windows.
const WINDOW_OVERLAP: usize = 2;

/// Maximum Stage-1 windows admitted before refusing a document pre-send.
const MAX_STAGE1_WINDOWS: usize = 60;

/// Stage-1 top-2 inclusion margin: expand top-2 alongside top-1 when within `0.15`.
const TOP2_MARGIN: f64 = 0.15;

/// Deterministic fallback chunk byte cap for unpunctuated megastrings in sentence mode.
const MAX_SENTENCE_BYTES: usize = 2_048;

/// Conservative JSON envelope + model name margin across System One and OpenAI.
const ENVELOPE_MARGIN_BYTES: usize = 256;

/// Conservative per-option JSON framing overhead across System One and OpenAI
/// (`{"value":"...","description":"..."},`).
const OPTION_OVERHEAD_BYTES: usize = 32;

// Schema derives emit metadata maps in sibling impls, scoped to result and option values.
#[allow(
    clippy::disallowed_types,
    reason = "schema derivation builds metadata; evidence remains typed"
)]
mod output {
    /// How `find` splits a document into selectable units.
    #[derive(
        Debug,
        Clone,
        Copy,
        Default,
        PartialEq,
        Eq,
        serde::Serialize,
        serde::Deserialize,
        schemars::JsonSchema,
    )]
    #[serde(rename_all = "lowercase")]
    pub enum FindUnit {
        /// Nonblank lines separated by `\n` (default).
        #[default]
        Line,
        /// Sentences split deterministically with exact Unicode scalar offsets.
        Sentence,
    }

    /// A chosen line or sentence and its Unicode scalar offsets in the record.
    #[derive(Debug, Clone, PartialEq, serde::Serialize, schemars::JsonSchema)]
    pub(crate) struct Span {
        /// The matched slice of the original text.
        pub(crate) text: String,
        /// Inclusive start, counted in Unicode scalar values.
        pub(crate) start: usize,
        /// Exclusive end, counted in Unicode scalar values.
        pub(crate) end: usize,
    }
}
pub use output::FindUnit;
pub(crate) use output::Span;

impl FindUnit {
    /// Whether this unit is the default line mode.
    #[must_use]
    pub(crate) const fn is_line(&self) -> bool {
        matches!(self, Self::Line)
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Sentence => "sentence",
        }
    }

    const fn none_description(self) -> &'static str {
        match self {
            Self::Line => "No line answers the question.",
            Self::Sentence => "No sentence answers the question.",
        }
    }
}

/// A question selecting one nonblank line or sentence of each record.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Find {
    pub(crate) text: String,
    pub(crate) unit: FindUnit,
    pub(crate) threshold: Threshold,
}

impl Find {
    /// Create a nonblank question with default line splitting.
    ///
    /// # Errors
    /// Returns `usage.question` for a blank question.
    pub(crate) fn new(text: impl Into<String>) -> Result<Self, Error> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Question,
                crate::core::diagnostic::requirement("question", "nonblank text", "blank text"),
            ));
        }
        Ok(Self {
            text,
            unit: FindUnit::Line,
            threshold: Threshold::default(),
        })
    }

    fn unit_instructions(&self) -> String {
        let noun = self.unit.noun();
        format!(
            "Select the {noun} that contains the answer to this question. Select none only if no {noun} contains the answer.\n\nQuestion: {}",
            self.text
        )
    }

    fn window_instructions(&self) -> String {
        format!(
            "Select the section that contains the answer to this question. Select none only if no section contains the answer.\n\nQuestion: {}",
            self.text
        )
    }

    /// Estimate asks consumed by this `find` question on `text` for cross-step accounting.
    ///
    /// When `failed_ask_cap` is true, returns `0` if Stage 1 exceeded `step_budget` (refused
    /// pre-send), or `stage1_groups.len()` if Stage 1 ran and Stage 2 was refused.
    /// When `answered_none` is true, bounds TwoStage at `(stage1_groups.len() + 1).min(step_budget)`
    /// so Stage-2 `"none"` is never undercounted (since `Row<Find>` uses `NoDetail`).
    #[must_use]
    pub(crate) fn asks_spent(
        &self,
        text: &str,
        limits: crate::core::Limits,
        step_budget: usize,
        answered_none: bool,
        failed_ask_cap: bool,
    ) -> usize {
        match plan(self, text, limits.with_max_asks_per_record(None)) {
            Ok(FindPlan::Empty) | Err(_) => 0,
            Ok(FindPlan::Single(_)) => usize::from(!failed_ask_cap),
            Ok(FindPlan::TwoStage { stage1_groups, .. }) => {
                let stage1 = stage1_groups.len();
                if failed_ask_cap {
                    if stage1 > step_budget { 0 } else { stage1 }
                } else if answered_none {
                    stage1.saturating_add(1).min(step_budget)
                } else {
                    stage1.saturating_add(1)
                }
            }
        }
    }
}

pub(crate) fn units(text: &str) -> Vec<Span> {
    let mut start = 0;
    text.split_inclusive('\n')
        .filter_map(|part| {
            let line = part.strip_suffix('\n').unwrap_or(part);
            let line = if part.ends_with('\n') {
                line.strip_suffix('\r').unwrap_or(line)
            } else {
                line
            };
            let unit = Span {
                text: line.to_owned(),
                start,
                end: start + line.chars().count(),
            };
            start += part.chars().count();
            (!line.trim().is_empty()).then_some(unit)
        })
        .collect()
}

fn split_units(text: &str, unit: FindUnit) -> Vec<Span> {
    match unit {
        FindUnit::Line => units(text),
        FindUnit::Sentence => units_by_sentence(text),
    }
}

const fn is_closing_punct(ch: char) -> bool {
    matches!(
        ch,
        ')' | ']' | '}' | '"' | '\'' | '”' | '’' | '»' | '」' | '』' | '）' | '】'
    )
}

const fn is_opening_punct(ch: char) -> bool {
    matches!(
        ch,
        '(' | '[' | '{' | '"' | '\'' | '“' | '‘' | '«' | '「' | '『' | '（' | '【'
    )
}

fn is_always_protected_abbrev(lower: &str) -> bool {
    matches!(
        lower,
        "mr" | "mrs"
            | "ms"
            | "dr"
            | "prof"
            | "sr"
            | "jr"
            | "st"
            | "rev"
            | "hon"
            | "gen"
            | "col"
            | "lt"
            | "sgt"
            | "capt"
            | "cmdr"
            | "adm"
            | "gov"
            | "sen"
            | "rep"
            | "pres"
            | "supt"
            | "dept"
            | "fig"
            | "figs"
            | "no"
            | "nos"
            | "vol"
            | "vols"
            | "ch"
            | "art"
            | "eq"
            | "eqs"
            | "ref"
            | "refs"
            | "tab"
            | "pt"
            | "pp"
            | "est"
            | "inc"
            | "ltd"
            | "corp"
            | "co"
            | "vs"
            | "cf"
            | "approx"
            | "ca"
            | "jan"
            | "feb"
            | "mar"
            | "apr"
            | "jun"
            | "jul"
            | "aug"
            | "sep"
            | "sept"
            | "oct"
            | "nov"
            | "dec"
            | "mon"
            | "tue"
            | "tues"
            | "wed"
            | "thu"
            | "thur"
            | "thurs"
            | "fri"
            | "sat"
            | "sun"
            | "mt"
            | "ft"
            | "ave"
            | "blvd"
            | "rd"
            | "ln"
            | "ct"
            | "pl"
            | "sq"
            | "ste"
            | "apt"
            | "bldg"
            | "e.g"
            | "i.e"
            | "al"
    )
}

fn is_continuation_abbrev(lower: &str) -> bool {
    matches!(
        lower,
        "etc" | "mg" | "mcg" | "ml" | "dl" | "kg" | "cm" | "mm" | "hr" | "hrs" | "min" | "sec"
    )
}

fn is_single_letter_label_prefix(lower: &str) -> bool {
    matches!(
        lower,
        "hepatitis"
            | "type"
            | "stage"
            | "grade"
            | "class"
            | "group"
            | "vitamin"
            | "factor"
            | "category"
            | "phase"
            | "arm"
            | "cohort"
            | "part"
            | "section"
            | "table"
            | "figure"
            | "appendix"
            | "tier"
            | "level"
            | "plan"
            | "option"
            | "schedule"
            | "blood"
            | "antigen"
            | "globulin"
            | "cell"
            | "cells"
    )
}

fn is_sentence_starter_after_single_letter(word: &str) -> bool {
    matches!(
        word,
        "The"
            | "A"
            | "An"
            | "This"
            | "That"
            | "These"
            | "Those"
            | "It"
            | "He"
            | "She"
            | "They"
            | "We"
            | "There"
            | "Here"
            | "In"
            | "On"
            | "At"
            | "After"
            | "Before"
            | "During"
            | "However"
            | "No"
            | "Yes"
            | "Follow-up"
            | "Patient"
            | "Patients"
            | "Results"
            | "Summary"
    )
}

fn is_dotted_abbrev(token: &str) -> bool {
    let mut parts = 0usize;
    for part in token.split('.') {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_alphabetic()) {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

fn is_protected_period(sentence_before_dot: &str, after_closers: &str) -> bool {
    let Some(next_ch) = after_closers.trim_start().chars().next() else {
        return false;
    };
    // Ellipsis followed by lowercase continuation does not end the sentence.
    if sentence_before_dot.ends_with('.') {
        return next_ch.is_lowercase();
    }
    let trimmed = sentence_before_dot.trim();
    // Numbered list marker at the start of a sentence (e.g. "1. First item."),
    // bounded to 1..=4 digits so scanning is O(1) and long numeric IDs still split.
    if (1..=4).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let raw_token = trimmed
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or(trimmed);
    let token = raw_token.trim_start_matches(is_opening_punct);
    if token.is_empty() || token.len() > 16 {
        return false;
    }
    // Match single-letter lowercase abbreviations case-sensitively so uppercase
    // "G.", "P.", and "V." (e.g. "G. Smith", "Factor V. The patient") flow through
    // the single-letter initial/label branch below.
    if matches!(token, "p" | "v") {
        return true;
    }
    if token == "g" {
        return next_ch.is_lowercase()
            || next_ch.is_ascii_digit()
            || matches!(next_ch, ',' | ';' | '/' | ')' | '(');
    }
    let lower = token.to_ascii_lowercase();
    if is_always_protected_abbrev(&lower) {
        return true;
    }
    if is_continuation_abbrev(&lower) {
        return next_ch.is_lowercase()
            || next_ch.is_ascii_digit()
            || matches!(next_ch, ',' | ';' | '/' | ')' | '(');
    }
    // Single-letter initial (e.g. "J. Smith", "A. B. Jones"), excluding clinical/label
    // tokens such as "hepatitis B. The patient" or "stage A. Follow-up".
    if token.len() == 1 && token.bytes().all(|b| b.is_ascii_alphabetic()) {
        let prev_word = trimmed.split_whitespace().rev().nth(1).map(|w| {
            w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_ascii_lowercase()
        });
        if prev_word
            .as_deref()
            .is_some_and(is_single_letter_label_prefix)
        {
            return false;
        }
        let next_raw = after_closers.split_whitespace().next().unwrap_or("");
        // Preserve chained initials such as "A. B. Jones" or "J. A. Smith".
        let is_chained_initial = matches!(
            next_raw.as_bytes(),
            [letter, b'.'] if letter.is_ascii_uppercase()
        );
        if !is_chained_initial {
            let next_word = next_raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if is_sentence_starter_after_single_letter(next_word) {
                return false;
            }
        }
        return true;
    }
    // Dotted abbreviations such as q.d., b.i.d., p.o., p.r.n., a.m., p.m., U.S.
    if token.contains('.') && is_dotted_abbrev(token) {
        return next_ch.is_lowercase()
            || next_ch.is_ascii_digit()
            || matches!(next_ch, ',' | ';' | '(' | ')' | '/');
    }
    false
}

/// Emit `text[byte_start..byte_end]` as one `Span`, or deterministically split
/// it into `<= MAX_SENTENCE_BYTES` chunks when it exceeds the fallback cap,
/// preserving exact zero-based Unicode scalar offsets into the original `text`.
fn emit_sentence_span(
    out: &mut Vec<Span>,
    text: &str,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
) {
    let Some(slice) = text.get(byte_start..byte_end) else {
        return;
    };
    if slice.trim().is_empty() {
        return;
    }
    if slice.len() <= MAX_SENTENCE_BYTES {
        out.push(Span {
            text: slice.to_owned(),
            start: char_start,
            end: char_end,
        });
        return;
    }
    let mut cur_byte = byte_start;
    let mut cur_char = char_start;
    while cur_byte < byte_end {
        let Some(rest) = text.get(cur_byte..byte_end) else {
            break;
        };
        let lead_ws = rest.len() - rest.trim_start().len();
        if lead_ws > 0 {
            if let Some(ws) = rest.get(..lead_ws) {
                cur_char += ws.chars().count();
            }
            cur_byte += lead_ws;
        }
        if cur_byte >= byte_end {
            break;
        }
        if byte_end - cur_byte <= MAX_SENTENCE_BYTES {
            if let Some(tail) = text.get(cur_byte..byte_end) {
                let trimmed = tail.trim_end();
                if !trimmed.is_empty() {
                    out.push(Span {
                        text: trimmed.to_owned(),
                        start: cur_char,
                        end: cur_char + trimmed.chars().count(),
                    });
                }
            }
            break;
        }
        let mut cap_byte = cur_byte + MAX_SENTENCE_BYTES;
        while cap_byte > cur_byte && !text.is_char_boundary(cap_byte) {
            cap_byte -= 1;
        }
        let half = cur_byte + (MAX_SENTENCE_BYTES / 2);
        let split_byte = text
            .get(cur_byte..cap_byte)
            .and_then(|window| {
                window
                    .char_indices()
                    .rev()
                    .find(|(offset, ch)| ch.is_whitespace() && cur_byte + *offset >= half)
                    .map(|(offset, _)| cur_byte + offset)
            })
            .unwrap_or(cap_byte);
        let split_byte = if split_byte > cur_byte {
            split_byte
        } else {
            cap_byte
        };
        if let Some(raw_chunk) = text.get(cur_byte..split_byte) {
            let trimmed = raw_chunk.trim_end();
            if !trimmed.is_empty() {
                out.push(Span {
                    text: trimmed.to_owned(),
                    start: cur_char,
                    end: cur_char + trimmed.chars().count(),
                });
            }
            cur_char += raw_chunk.chars().count();
        }
        cur_byte = split_byte;
    }
}

#[derive(Clone, Copy)]
enum PendingBoundary {
    None,
    AfterWhitespace,
    Immediate,
}

/// Deterministic linear-time sentence splitter preserving exact zero-based
/// Unicode scalar offsets into the original un-normalized `text`.
fn units_by_sentence(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut char_pos = 0usize;
    let mut sent_byte_start: Option<usize> = None;
    let mut sent_char_start = 0usize;
    let mut last_non_ws_byte_end = 0usize;
    let mut last_non_ws_char_end = 0usize;
    let mut newlines_since_non_ws = 0usize;
    let mut pending_boundary = PendingBoundary::None;

    for (idx, ch) in text.char_indices() {
        let next_byte = idx + ch.len_utf8();
        let next_char = char_pos + 1;

        if ch.is_whitespace() {
            if !matches!(pending_boundary, PendingBoundary::None)
                && let Some(start_b) = sent_byte_start.take()
            {
                emit_sentence_span(
                    &mut out,
                    text,
                    start_b,
                    last_non_ws_byte_end,
                    sent_char_start,
                    last_non_ws_char_end,
                );
                pending_boundary = PendingBoundary::None;
                newlines_since_non_ws = 0;
                char_pos = next_char;
                continue;
            }
            if ch == '\n' {
                newlines_since_non_ws += 1;
                if newlines_since_non_ws >= 2
                    && let Some(start_b) = sent_byte_start.take()
                {
                    emit_sentence_span(
                        &mut out,
                        text,
                        start_b,
                        last_non_ws_byte_end,
                        sent_char_start,
                        last_non_ws_char_end,
                    );
                    newlines_since_non_ws = 0;
                }
            }
            char_pos = next_char;
            continue;
        }

        newlines_since_non_ws = 0;
        let start_b = match sent_byte_start {
            Some(existing) => existing,
            None => {
                sent_byte_start = Some(idx);
                sent_char_start = char_pos;
                idx
            }
        };
        last_non_ws_byte_end = next_byte;
        last_non_ws_char_end = next_char;

        if !matches!(pending_boundary, PendingBoundary::None) {
            if is_closing_punct(ch) {
                let after = text.get(next_byte..).unwrap_or("");
                let ready = match pending_boundary {
                    PendingBoundary::Immediate => !after.starts_with(is_closing_punct),
                    PendingBoundary::AfterWhitespace => {
                        after.is_empty()
                            || (!after.starts_with(is_closing_punct)
                                && after.starts_with(char::is_whitespace))
                    }
                    PendingBoundary::None => false,
                };
                if ready {
                    emit_sentence_span(
                        &mut out,
                        text,
                        start_b,
                        last_non_ws_byte_end,
                        sent_char_start,
                        last_non_ws_char_end,
                    );
                    sent_byte_start = None;
                    pending_boundary = PendingBoundary::None;
                }
            } else {
                pending_boundary = PendingBoundary::None;
            }
            char_pos = next_char;
            continue;
        }

        if matches!(ch, '。' | '！' | '？') {
            let after = text.get(next_byte..).unwrap_or("");
            if !after.starts_with(['。', '！', '？', '.', '!', '?']) {
                if after.starts_with(is_closing_punct) {
                    pending_boundary = PendingBoundary::Immediate;
                } else {
                    emit_sentence_span(
                        &mut out,
                        text,
                        start_b,
                        last_non_ws_byte_end,
                        sent_char_start,
                        last_non_ws_char_end,
                    );
                    sent_byte_start = None;
                }
            }
        } else if matches!(ch, '.' | '!' | '?') {
            let after = text.get(next_byte..).unwrap_or("");
            if !after.starts_with(['.', '!', '?']) {
                let after_closers = after.trim_start_matches(is_closing_punct);
                let followed_by_break =
                    after_closers.is_empty() || after_closers.starts_with(char::is_whitespace);
                if followed_by_break {
                    let protected = ch == '.'
                        && is_protected_period(text.get(start_b..idx).unwrap_or(""), after_closers);
                    if !protected {
                        if after.len() != after_closers.len() {
                            pending_boundary = PendingBoundary::AfterWhitespace;
                        } else {
                            emit_sentence_span(
                                &mut out,
                                text,
                                start_b,
                                last_non_ws_byte_end,
                                sent_char_start,
                                last_non_ws_char_end,
                            );
                            sent_byte_start = None;
                        }
                    }
                }
            }
        }

        char_pos = next_char;
    }

    if let Some(start_b) = sent_byte_start {
        emit_sentence_span(
            &mut out,
            text,
            start_b,
            last_non_ws_byte_end,
            sent_char_start,
            last_non_ws_char_end,
        );
    }

    out
}

fn json_escaped_len(text: &str) -> usize {
    let mut len = 0usize;
    for byte in text.bytes() {
        len += match byte {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

fn option_wire_bytes(label_len: usize, description: &str) -> usize {
    OPTION_OVERHEAD_BYTES + label_len + json_escaped_len(description)
}

fn ask_base_bytes(instructions: &str, none_description: &str) -> usize {
    ENVELOPE_MARGIN_BYTES
        + json_escaped_len(instructions)
        + option_wire_bytes("none".len(), none_description)
}

fn record_too_large() -> Error {
    Error::from_contract(
        Code::RecordTooLarge,
        "the document exceeds the maximum size supported by find",
    )
}

#[derive(Debug)]
struct Window {
    range: Range<usize>,
    text: String,
    wire_bytes: usize,
}

#[derive(Debug)]
enum FindPlan {
    Empty,
    Single(Vec<Span>),
    TwoStage {
        units: Vec<Span>,
        windows: Vec<Window>,
        stage1_groups: Vec<Range<usize>>,
    },
}

fn plan(question: &Find, field: &str, limits: crate::core::Limits) -> Result<FindPlan, Error> {
    let units = split_units(field, question.unit);
    if units.is_empty() {
        return Ok(FindPlan::Empty);
    }
    let max_options = limits
        .options
        .map_or(SINGLE_STAGE_MAX_UNITS, |n| n.get().saturating_sub(1));
    if max_options == 0 {
        return Err(record_too_large());
    }
    let single_unit_cap = SINGLE_STAGE_MAX_UNITS.min(max_options);
    let request_limit = limits.request_bytes.get();

    let unit_instructions = question.unit_instructions();
    let single_base = ask_base_bytes(&unit_instructions, question.unit.none_description());
    let mut single_bytes = single_base;
    let mut fits_single = units.len() <= single_unit_cap;
    for (i, unit) in units.iter().enumerate() {
        let label_len = 1 + digit_count(i + 1);
        let bytes = option_wire_bytes(label_len, &unit.text);
        if single_base.saturating_add(bytes) > request_limit {
            return Err(record_too_large());
        }
        single_bytes = single_bytes.saturating_add(bytes);
        if single_bytes > request_limit {
            fits_single = false;
        }
    }
    if fits_single {
        return Ok(FindPlan::Single(units));
    }

    // Two-stage hierarchical windowing: bound windows by count (<= 60) and byte
    // budget (< limits.request_bytes) so both Stage 1 and Stage 2 fit cleanly.
    let window_instructions = question.window_instructions();
    let window_base = ask_base_bytes(&window_instructions, "No section answers the question.");
    if window_base >= request_limit {
        return Err(record_too_large());
    }
    let single_window_max = request_limit - window_base;
    // Target half the Stage-2 budget per window so top-1 U top-2 fits in one
    // Stage-2 request whenever individual units permit.
    let stage2_budget = request_limit.saturating_sub(single_base);
    let target_window_bytes = (stage2_budget / 2).min(single_window_max);

    let mut windows = Vec::new();
    let mut start = 0usize;
    let stage2_label_len = 1 + digit_count(WINDOW_SIZE * 2);
    while start < units.len() {
        let mut end = start;
        let mut text = String::new();
        let mut escaped_bytes = 0usize;
        let mut stage2_window_bytes = 0usize;
        let window_label_len = 1 + digit_count(windows.len() + 1);
        while end < units.len() && end - start < WINDOW_SIZE {
            let Some(unit) = units.get(end) else {
                break;
            };
            let unit_escaped = json_escaped_len(&unit.text);
            let sep = usize::from(!text.is_empty());
            // "\n" takes 2 escaped bytes in JSON.
            let added = (sep * 2) + unit_escaped;
            let candidate_wire = OPTION_OVERHEAD_BYTES + window_label_len + escaped_bytes + added;
            let stage2_added = OPTION_OVERHEAD_BYTES + stage2_label_len + unit_escaped;
            if end > start
                && (candidate_wire > target_window_bytes
                    || stage2_window_bytes.saturating_add(stage2_added) > target_window_bytes)
            {
                break;
            }
            if candidate_wire > single_window_max
                || stage2_window_bytes.saturating_add(stage2_added) > stage2_budget
            {
                return Err(record_too_large());
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&unit.text);
            escaped_bytes += added;
            stage2_window_bytes = stage2_window_bytes.saturating_add(stage2_added);
            end += 1;
        }
        let wire_bytes = OPTION_OVERHEAD_BYTES + window_label_len + escaped_bytes;
        windows.push(Window {
            range: start..end,
            text,
            wire_bytes,
        });
        if windows.len() > MAX_STAGE1_WINDOWS {
            return Err(record_too_large());
        }
        if end >= units.len() {
            break;
        }
        let len = end - start;
        let overlap = WINDOW_OVERLAP.min(len.saturating_sub(1));
        start = end - overlap;
    }

    // Partition windows into one or more Stage-1 asks, each strictly within
    // request_bytes and max_options.
    let mut stage1_groups = Vec::new();
    let mut group_start = 0usize;
    let mut group_bytes = window_base;
    for (idx, window) in windows.iter().enumerate() {
        let group_count = idx - group_start;
        if group_count > 0
            && (group_count >= max_options
                || group_bytes.saturating_add(window.wire_bytes) > request_limit)
        {
            stage1_groups.push(group_start..idx);
            group_start = idx;
            group_bytes = window_base;
        }
        group_bytes = group_bytes.saturating_add(window.wire_bytes);
        if group_bytes > request_limit {
            return Err(record_too_large());
        }
    }
    if group_start < windows.len() {
        stage1_groups.push(group_start..windows.len());
    }

    Ok(FindPlan::TwoStage {
        units,
        windows,
        stage1_groups,
    })
}

const fn digit_count(mut n: usize) -> usize {
    let mut count = 1;
    while n >= 10 {
        n /= 10;
        count += 1;
    }
    count
}

enum Stage1Decision {
    Failed(Error),
    StopNone(Probability),
    Expand(Vec<usize>),
}

fn evaluate_stage1(
    question: &Find,
    units: &[Span],
    windows: &[Window],
    stage1_groups: &[Range<usize>],
    answers: &[Result<crate::core::AskAnswer, Error>],
    limits: crate::core::Limits,
) -> Stage1Decision {
    let mut all_none_won = true;
    let mut min_none_p: Option<Probability> = None;
    let mut scores: Vec<(usize, Probability)> = Vec::with_capacity(windows.len());

    for (group_idx, range) in stage1_groups.iter().enumerate() {
        let answer = match answers.get(group_idx) {
            Some(Ok(answer)) => answer,
            Some(Err(error)) => return Stage1Decision::Failed(error.clone()),
            None => {
                return Stage1Decision::Failed(Error::new(
                    ErrorKind::Reply,
                    "the round is missing a Stage-1 answer",
                ));
            }
        };
        let probs = answer.probabilities();
        let (_, winner_p) = crate::core::ask::argmax(probs);
        let Some(&none_p) = probs.last() else {
            return Stage1Decision::Failed(Error::new(
                ErrorKind::Reply,
                "the backend gave an empty choice reply",
            ));
        };
        // Stop early ONLY when `none` wins at or above `threshold` (never on unsure).
        let none_won = none_p == winner_p && question.threshold.verdict(none_p) == Verdict::Yes;
        if !none_won {
            all_none_won = false;
        }
        min_none_p = Some(match min_none_p {
            Some(existing) if existing <= none_p => existing,
            _ => none_p,
        });
        for (offset, window_idx) in range.clone().enumerate() {
            if let Some(&p) = probs.get(offset) {
                scores.push((window_idx, p));
            }
        }
    }

    if all_none_won && let Some(p) = min_none_p {
        return Stage1Decision::StopNone(p);
    }

    // Select top-1 window (earliest index breaks ties), plus top-2 when within
    // TOP2_MARGIN (0.15), then deduplicate expanded unit indices in document order.
    let mut ranked = scores;
    ranked.sort_by(|(idx_a, p_a), (idx_b, p_b)| {
        p_b.get()
            .total_cmp(&p_a.get())
            .then_with(|| idx_a.cmp(idx_b))
    });
    let Some(&(top1_idx, top1_p)) = ranked.first() else {
        return Stage1Decision::Failed(Error::new(
            ErrorKind::Reply,
            "Stage 1 produced no window probabilities",
        ));
    };
    let top2 = ranked
        .get(1)
        .copied()
        .filter(|&(_, top2_p)| top2_p.get() + TOP2_MARGIN + 1e-12 >= top1_p.get());

    let collect_indices = |selected: &[usize]| -> Vec<usize> {
        let mut unique = BTreeSet::new();
        for &w_idx in selected {
            if let Some(window) = windows.get(w_idx) {
                unique.extend(window.range.clone());
            }
        }
        unique.into_iter().collect()
    };

    let candidate_indices = match top2 {
        Some((top2_idx, _)) => {
            let combined = collect_indices(&[top1_idx, top2_idx]);
            // Guard against two oversized line windows exceeding request_bytes together.
            let base = ask_base_bytes(
                &question.unit_instructions(),
                question.unit.none_description(),
            );
            let combined_bytes: usize = combined
                .iter()
                .enumerate()
                .filter_map(|(i, &u_idx)| {
                    units
                        .get(u_idx)
                        .map(|u| option_wire_bytes(1 + digit_count(i + 1), &u.text))
                })
                .fold(base, usize::saturating_add);
            let max_options = limits
                .options
                .map_or(usize::MAX, |n| n.get().saturating_sub(1));
            if combined_bytes <= limits.request_bytes.get() && combined.len() <= max_options {
                combined
            } else {
                collect_indices(&[top1_idx])
            }
        }
        None => collect_indices(&[top1_idx]),
    };

    Stage1Decision::Expand(candidate_indices)
}

#[expect(clippy::expect_used, reason = "generated option labels are nonblank")]
fn build_unit_ask(question: &Find, units: &[Span], indices: Option<&[usize]>) -> Ask {
    let mut options: Vec<ChoiceOption> = match indices {
        Some(indices) => indices
            .iter()
            .enumerate()
            .filter_map(|(i, &unit_idx)| {
                units.get(unit_idx).map(|unit| {
                    ChoiceOption::new(format!("u{}", i + 1))
                        .expect("generated label")
                        .description(unit.text.clone())
                })
            })
            .collect(),
        None => units
            .iter()
            .enumerate()
            .map(|(i, unit)| {
                ChoiceOption::new(format!("u{}", i + 1))
                    .expect("generated label")
                    .description(unit.text.clone())
            })
            .collect(),
    };
    options.push(
        ChoiceOption::new("none")
            .expect("nonblank label")
            .description(question.unit.none_description()),
    );
    Ask::Choice {
        instructions: question.unit_instructions(),
        options,
    }
}

fn read_unit_answer(
    question: &Find,
    units: Vec<Span>,
    indices: Option<&[usize]>,
    answer: &crate::core::AskAnswer,
) -> Outcome {
    let probabilities = answer.probabilities();
    let count = indices.map_or(units.len(), <[usize]>::len);
    let detail = Detail::Labels(
        probabilities
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    if i == count {
                        "none".to_owned()
                    } else {
                        format!("u{}", i + 1)
                    },
                    *p,
                )
            })
            .collect::<BTreeMap<_, _>>(),
    );
    let (winner, p) = crate::core::ask::argmax(probabilities);
    if question.threshold.verdict(p) != Verdict::Yes {
        return Outcome::Unsure {
            p,
            detail: Some(detail),
        };
    }
    if probabilities.last().is_some_and(|none| *none == p) {
        return Outcome::Answered {
            answer: Answer::Span(None),
            p: Some(p),
            detail: Some(detail),
        };
    }
    let original_idx = match indices {
        Some(indices) => indices.get(winner).copied(),
        None => Some(winner),
    };
    Outcome::Answered {
        answer: Answer::Span(original_idx.and_then(|idx| units.into_iter().nth(idx))),
        p: Some(p),
        detail: Some(detail),
    }
}

impl super::Function for Find {
    #[expect(clippy::expect_used, reason = "generated option labels are nonblank")]
    fn try_asks_record(
        &self,
        record: &crate::core::AdmittedRecord,
        limits: crate::core::Limits,
    ) -> Result<Vec<Ask>, Error> {
        match plan(self, record.field(), limits)? {
            FindPlan::Empty => Ok(Vec::new()),
            FindPlan::Single(units) => {
                limits.check_asks(0, 1)?;
                Ok(vec![build_unit_ask(self, &units, None)])
            }
            FindPlan::TwoStage {
                windows,
                stage1_groups,
                ..
            } => {
                limits.check_asks(0, stage1_groups.len())?;
                let instructions = self.window_instructions();
                let mut asks = Vec::with_capacity(stage1_groups.len());
                for group in stage1_groups {
                    let mut options = Vec::with_capacity(group.len() + 1);
                    for window_idx in group {
                        if let Some(window) = windows.get(window_idx) {
                            options.push(
                                ChoiceOption::new(format!("w{}", window_idx + 1))
                                    .expect("generated label")
                                    .description(window.text.clone()),
                            );
                        }
                    }
                    options.push(
                        ChoiceOption::new("none")
                            .expect("nonblank label")
                            .description("No section answers the question."),
                    );
                    asks.push(Ask::Choice {
                        instructions: instructions.clone(),
                        options,
                    });
                }
                Ok(asks)
            }
        }
    }

    fn followup_record(
        context: crate::core::FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> Result<Vec<Ask>, Error> {
        let question = context.question();
        let answers = context.answers();
        let FindPlan::TwoStage {
            units,
            windows,
            stage1_groups,
        } = plan(question, context.record().field(), limits)?
        else {
            return Ok(Vec::new());
        };
        if answers.len() > stage1_groups.len() {
            return Ok(Vec::new());
        }
        match evaluate_stage1(question, &units, &windows, &stage1_groups, answers, limits) {
            Stage1Decision::Failed(_) | Stage1Decision::StopNone(_) => Ok(Vec::new()),
            Stage1Decision::Expand(indices) => {
                limits.check_asks(answers.len(), 1)?;
                Ok(vec![build_unit_ask(question, &units, Some(&indices))])
            }
        }
    }

    fn read_record(
        context: crate::core::FunctionAnswers<'_, Self>,
        limits: crate::core::Limits,
    ) -> Outcome {
        let question = context.question();
        let answers = context.answers();
        let planned = match plan(question, context.record().field(), limits) {
            Ok(planned) => planned,
            Err(error) => return Outcome::Failed { error },
        };
        match planned {
            FindPlan::Empty => Outcome::Answered {
                answer: Answer::Span(None),
                p: None,
                detail: None,
            },
            FindPlan::Single(units) => {
                let answer = match super::single(answers) {
                    Ok(answer) => answer,
                    Err(error) => return Outcome::Failed { error },
                };
                read_unit_answer(question, units, None, answer)
            }
            FindPlan::TwoStage {
                units,
                windows,
                stage1_groups,
            } => match evaluate_stage1(question, &units, &windows, &stage1_groups, answers, limits)
            {
                Stage1Decision::Failed(error) => Outcome::Failed { error },
                Stage1Decision::StopNone(p) => Outcome::Answered {
                    answer: Answer::Span(None),
                    p: Some(p),
                    detail: None,
                },
                Stage1Decision::Expand(indices) => match answers.get(stage1_groups.len()) {
                    Some(Ok(answer)) => read_unit_answer(question, units, Some(&indices), answer),
                    Some(Err(error)) => Outcome::Failed {
                        error: error.clone(),
                    },
                    None => Outcome::Failed {
                        error: Error::new(
                            ErrorKind::Reply,
                            "the round is missing a Stage-2 answer",
                        ),
                    },
                },
            },
        }
    }
}
