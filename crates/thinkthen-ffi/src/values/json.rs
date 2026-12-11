//! A row's saved JSON.
#![allow(
    unsafe_code,
    reason = "serialization borrows a live row and exclusive output slots"
)]
use crate::{
    Buffer, HostError, HostRow,
    exports::{THINKTHEN_OK, operation},
    row,
};
use thinkthen::layer;

/// Write the complete row as saved JSON, with character offsets and no original record.
/// Works for answered, unsure and failed rows and form entries. The independent buffer is yours.
/// # Safety
/// row is live; out is writable and empty; error is NULL or initialized. Free out with
/// thinkthen_buffer_free before filling it again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_row_to_json(
    row: *const HostRow,
    out: *mut Buffer,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller lends a live row and exclusive output slots.
    unsafe {
        operation(error, || {
            out.write(Buffer::default());
            let json = serde_json::to_string(&row::data(row)?.value.0)
                .map_err(|_| layer::internal_error())?;
            out.write(Buffer::new(json));
            Ok(THINKTHEN_OK)
        })
    }
}
