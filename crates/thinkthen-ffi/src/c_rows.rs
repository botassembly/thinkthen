//! The C row is the single loud read; views borrow its independently owned payload.
#![allow(
    unsafe_code,
    reason = "C lends initialized rows and exclusive output slots"
)]
use crate::{
    HostError, HostRow,
    builders::TextView,
    exports::{THINKTHEN_OK, operation},
    memory::{self},
    row,
    values::{self, ValueHandle},
};
use std::{ffi::c_char, ptr};
use thinkthen::{
    Code, Error, FunctionName, layer, questions,
    records::{IdKind, RecordId},
};

/// Borrow the row's NUL-terminated display text, valid until the row is freed or filled again.
/// # Safety
/// row is NULL or an initialized live row, with no concurrent mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_string(row: *const HostRow) -> *const c_char {
    // SAFETY: the row is borrowed until return; the allocation owns this C string.
    unsafe { row::data(row).map_or(c"".as_ptr(), |data| data.display.as_ptr()) }
}
/// Borrow the error's NUL-terminated code-and-message display until it is freed or filled again.
/// # Safety
/// error is NULL or an initialized live error, with no concurrent mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_error_string(error: *const HostError) -> *const c_char {
    // SAFETY: an initialized error owns its message buffer and its trailing NUL.
    unsafe {
        if memory::error_size(error.cast_mut()).is_some() && !(*error).message.data.is_null() {
            (*error).message.data.add((*error).message.len + 1).cast()
        } else {
            c"".as_ptr()
        }
    }
}
/// Return a failed row's code, including the first failed form entry; uncertainty is success.
/// # Safety
/// row is live and initialized; error is NULL or an initialized exclusive error slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_err_if_failed(
    row: *const HostRow,
    error: *mut HostError,
) -> i32 {
    // SAFETY: this call only borrows the payload and fills the error.
    unsafe {
        operation(error, || {
            let value = &row::data(row)?.value;
            let failure = value.0.failure();
            if let Some(error) = failure {
                return Err(error.clone());
            }
            Ok(THINKTHEN_OK)
        })
    }
}
// Write what read gives from the row's value, whatever the row's status.
unsafe fn read_field<T>(
    row: *const HostRow,
    out: *mut T,
    error: *mut HostError,
    read: impl FnOnce(&ValueHandle) -> Result<T, Error>,
) -> i32 {
    // SAFETY: the row owns the borrowed value; the output slots remain exclusive.
    unsafe {
        operation(error, || {
            out.write(read(&row::data(row)?.value)?);
            Ok(THINKTHEN_OK)
        })
    }
}
/// Read a typed row field. Missing answers leave the output unchanged.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_score(
    row: *const HostRow,
    out: *mut f64,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the value the answer is read from.
    unsafe {
        read_answer(row, out, error, FunctionName::Score, |data| {
            Ok(*data.value.answer::<questions::Score>()?)
        })
    }
}
/// Read a typed row field. Missing answers leave the output unchanged.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_rank(
    row: *const HostRow,
    out: *mut u64,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the value the answer is read from.
    unsafe {
        read_answer(row, out, error, FunctionName::Rank, |data| {
            Ok(data.value.answer::<questions::Rank>()?.get() as u64)
        })
    }
}
/// Read a typed row field. Missing answers leave the output unchanged.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_span(
    row: *const HostRow,
    out: *mut values::SpanView,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the value the answer is read from.
    unsafe {
        read_answer(row, out, error, FunctionName::Find, |data| {
            Ok(match data.value.answer::<questions::Find>()? {
                None => values::SpanView::default(),
                Some(found) => values::SpanView {
                    present: 1,
                    text: values::views::text(found.text()),
                    start: found.start() as u64,
                    end: found.end() as u64,
                },
            })
        })
    }
}
/// Read a typed row field. Missing answers leave the output unchanged.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_id(
    row: *const HostRow,
    out: *mut values::IdView,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the value the answer is read from.
    unsafe {
        read_field(row, out, error, |value| {
            let row = &value.0;
            let mut view = values::IdView {
                kind: IdKind::Absent.abi(),
                ..values::IdView::default()
            };
            match row.id() {
                None => {}
                Some(RecordId::String(text)) => {
                    view.kind = IdKind::String.abi();
                    view.text = values::views::text(text);
                }
                Some(RecordId::Integer(integer)) => {
                    view.kind = IdKind::Signed.abi();
                    view.signed_value = *integer;
                }
                Some(RecordId::Unsigned(integer)) => {
                    view.kind = IdKind::Unsigned.abi();
                    view.unsigned_value = *integer;
                }
                _ => return Err(layer::abi_error()),
            }
            Ok(view)
        })
    }
}
/// Read a decide answer into a bool, leaving it unchanged when there is no answer.
/// # Safety
/// row is initialized and live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_bool(
    row: *const HostRow,
    out: *mut bool,
    error: *mut HostError,
) -> i32 {
    // SAFETY: payload is live and out is exclusive until return.
    unsafe {
        read_answer(row, out, error, FunctionName::Decide, |data| {
            Ok(*data.value.answer::<questions::Decide>()?)
        })
    }
}

unsafe fn read_answer<T>(
    row: *const HostRow,
    out: *mut T,
    error: *mut HostError,
    function: FunctionName,
    read: impl FnOnce(&row::RowData) -> Result<T, Error>,
) -> i32 {
    // SAFETY: the caller lends a live row and exclusive output.
    unsafe {
        operation(error, || {
            let data = row::data(row)?;
            if data.value.function()? != function {
                return Err(layer::argument_error(Code::UsageFunction));
            }
            if data.value.status()? == thinkthen::Status::Unsure {
                return Ok(crate::THINKTHEN_UNSURE);
            }
            if let Some(error) = data.value.error()? {
                return Err(error.clone());
            }
            out.write(read(data)?);
            Ok(THINKTHEN_OK)
        })
    }
}
/// Read the chosen word's zero-based position in the admitted word array.
/// # Safety
/// row is initialized and live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_choice(
    row: *const HostRow,
    out: *mut i32,
    error: *mut HostError,
) -> i32 {
    // SAFETY: read_answer preserves the output when an answer is absent.
    unsafe {
        read_answer(row, out, error, FunctionName::Choose, |data| {
            let answer = data.value.answer::<questions::Choose>()?;
            data.domain
                .words
                .iter()
                .position(|word| word == answer)
                .and_then(|i| i32::try_from(i).ok())
                .ok_or_else(layer::abi_error)
        })
    }
}
/// Borrow a choose row's chosen word until the row is freed or filled again.
///
/// Returns THINKTHEN_OK with *out written; THINKTHEN_UNSURE with *out unchanged when the row is
/// not sure; or a negative code with *out unchanged: the record's own code when the row failed,
/// -THINKTHEN_CODE_USAGE_FUNCTION when the row is another function's.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_choice_text(
    row: *const HostRow,
    out: *mut TextView,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the word the view borrows.
    unsafe {
        read_answer(row, out, error, FunctionName::Choose, |data| {
            Ok(values::views::text(
                data.value.answer::<questions::Choose>()?,
            ))
        })
    }
}
/// Borrow a tag row's applied labels, in the answer's order, until the row is freed or filled
/// again; a count of 0 is a real answer.
///
/// Returns THINKTHEN_OK with *out and *count written; THINKTHEN_UNSURE with both unchanged when
/// the row is not sure; or a negative code with both unchanged: the record's own code when the
/// row failed, -THINKTHEN_CODE_USAGE_FUNCTION when the row is another function's.
/// # Safety
/// row is live; out and count are writable; error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_tag_labels(
    row: *const HostRow,
    out: *mut *const TextView,
    count: *mut usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the labels; count is written only with the list.
    unsafe {
        read_answer(row, out, error, FunctionName::Tag, |data| {
            count.write(data.tags.len());
            Ok(data.tags.as_ptr())
        })
    }
}
/// Borrow which question, backend and model gave the row, until the row is freed or filled
/// again.
///
/// Returns THINKTHEN_OK with *out written, or -THINKTHEN_CODE_USAGE_ABI with *out unchanged for
/// an annotation entry, which has no source.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_source(
    row: *const HostRow,
    out: *mut values::SourceView,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the strings the view borrows.
    unsafe {
        read_field(row, out, error, |value| {
            let row = &value.0;
            let source = row.source();
            Ok(values::SourceView {
                question_identity: values::views::text(source.question_identity()),
                backend: source.backend().abi(),
                model: values::views::text(source.model()),
            })
        })
    }
}
/// Borrow the run's name; out->data is NULL when the run has none.
///
/// Returns THINKTHEN_OK with *out written, or -THINKTHEN_CODE_USAGE_ABI with *out unchanged for
/// an annotation entry. The view lasts until the row is freed or filled again.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_source_name(
    row: *const HostRow,
    out: *mut TextView,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the name the view borrows.
    unsafe {
        read_field(row, out, error, |value| {
            let row = &value.0;
            Ok(row
                .source()
                .name()
                .map_or_else(TextView::default, values::views::text))
        })
    }
}
/// Write 1 to *out when the row carries detail, even an empty list, and 0 when it does not.
///
/// Returns THINKTHEN_OK with *out written. A failed row has no detail.
/// # Safety
/// row is live; out is writable and error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_has_detail(
    row: *const HostRow,
    out: *mut u8,
    error: *mut HostError,
) -> i32 {
    fn present<A, D>(outcome: &thinkthen::results::Outcome<A, D>) -> u8 {
        match outcome {
            thinkthen::results::Outcome::Answered { detail, .. }
            | thinkthen::results::Outcome::Unsure { detail, .. } => u8::from(detail.is_some()),
            _ => 0,
        }
    }
    // SAFETY: the row is borrowed and the output slot is exclusive.
    unsafe {
        read_field(row, out, error, |value| {
            let row = &value.0;
            macro_rules! read{($($variant:ident),*)=>{match row{$(thinkthen::results::AnyRow::$variant(row)=>present(row.outcome()),)*_=>return Err(layer::abi_error())}};}
            Ok(read!(
                Decide, Choose, Tag, Score, Filter, Rank, Find, Recognize, Relate, Annotate
            ))
        })
    }
}
/// Read one bool for every admitted tag label, in its original order.
/// # Safety
/// row is initialized and live; out holds count writable bools; error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_tags(
    row: *const HostRow,
    out: *mut bool,
    count: usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: all validation precedes writing the caller's complete bool array.
    unsafe {
        operation(error, || {
            let data = row::data(row)?;
            if data.value.function()? != FunctionName::Tag {
                return Err(layer::argument_error(Code::UsageFunction));
            }
            if let Some(error) = data.value.error()? {
                return Err(error.clone());
            }
            let answer = data.value.answer::<questions::Tag>()?;
            if count != data.domain.words.len() || (count > 0 && out.is_null()) {
                return Err(layer::argument_error(Code::UsageArgument));
            }
            for (i, label) in data.domain.words.iter().enumerate() {
                out.add(i).write(answer.contains(label));
            }
            Ok(THINKTHEN_OK)
        })
    }
}
pub(crate) unsafe fn project_list<T>(
    row: *const HostRow,
    out: *mut *const T,
    count: *mut usize,
    error: *mut HostError,
    read: impl FnOnce(&row::RowData) -> Result<&[T], Error>,
) -> i32 {
    // SAFETY: the row owns the borrowed list and callers lend exclusive output slots.
    unsafe {
        operation(error, || {
            let data = row::data(row)?;
            let list = read(data)?;
            out.write(list.as_ptr());
            count.write(list.len());
            Ok(THINKTHEN_OK)
        })
    }
}
/// Borrow the contiguous answer list until the row is freed or filled again.
/// # Safety
/// row is live; out and count are writable; error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_names(
    row: *const HostRow,
    out: *mut *const values::NameView,
    count: *mut usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the list and its strings.
    unsafe {
        project_list(row, out, count, error, |d| {
            d.value.answer::<questions::Recognize>()?;
            Ok(&d.names)
        })
    }
}
/// Borrow the contiguous answer list until the row is freed or filled again.
/// # Safety
/// row is live; out and count are writable; error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_relations(
    row: *const HostRow,
    out: *mut *const values::RelationView,
    count: *mut usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the row owns the list and its strings.
    unsafe {
        project_list(row, out, count, error, |d| {
            d.value.answer::<questions::Relate>()?;
            Ok(&d.relations)
        })
    }
}
/// Borrow every name in a relate row's detail, including names without a relation.
/// # Safety
/// row is live; out and count are writable, error is NULL or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_detail_names(
    row: *const HostRow,
    out: *mut *const values::NameView,
    count: *mut usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: detail remains inspectable even for a failed row and borrows its owner.
    unsafe {
        operation(error, || {
            let data = row::data(row)?;
            data.value.detail::<questions::Relate>()?;
            out.write(data.names.as_ptr());
            count.write(data.names.len());
            Ok(THINKTHEN_OK)
        })
    }
}
/// Copy a named form entry into an independently owned row.
/// # Safety
/// row is live; name is readable; out and error are initialized exclusive output slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_answer_entry(
    row: *const HostRow,
    name: *const u8,
    len: usize,
    out: *mut HostRow,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the parent remains live until its typed entry and domain have been copied.
    unsafe {
        operation(error, || {
            let size = memory::row_size(out)?;
            if ptr::eq(row, out) {
                return Err(layer::argument_error(Code::UsageArgument));
            }
            let data = row::data(row)?;
            let name = memory::text(name, len)?;
            let entry = data
                .value
                .answer::<questions::Annotate>()?
                .get(name)
                .ok_or_else(|| layer::argument_error(Code::UsageName))?;
            let thinkthen::results::AnyRow::Annotate(parent) = &data.value.0 else {
                return Err(layer::abi_error());
            };
            let domain = data.domain.entries.get(name).cloned().unwrap_or_default();
            let result = HostRow::from_value(
                size,
                ValueHandle::from_any(layer::entry_row(parent, entry.clone())),
                domain,
            )?;
            HostRow::clear(out);
            result.write(out);
            Ok(THINKTHEN_OK)
        })
    }
}
