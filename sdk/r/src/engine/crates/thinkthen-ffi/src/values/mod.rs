//! Typed complex projections own decoded values, never borrowed row allocations.
#![allow(
    unsafe_code,
    reason = "projections read supported native prefixes and counted owned buffers"
)]
mod json;
pub(crate) mod views;
pub use json::*;
use std::any::Any;
use thinkthen::{
    Error, FunctionName, layer,
    results::{AnyRow, Function, Outcome, Row},
};
pub use views::*;
/// A copy of a row's answer, which the thinkthen_row_* readers project.
#[derive(Debug, Clone)]
pub(crate) struct ValueHandle(pub(crate) AnyRow);
impl ValueHandle {
    /// Own one engine row.
    pub(crate) fn from_any(row: AnyRow) -> Self {
        Self(row)
    }
    pub(crate) fn function(&self) -> Result<FunctionName, Error> {
        Ok(self.0.function())
    }
    pub(crate) fn typed<F: Function>(&self) -> Result<&Outcome<F::Answer, F::Detail>, Error> {
        if self.function()? != F::NAME {
            return Err(layer::argument_error(thinkthen::Code::UsageFunction));
        }
        let value: &dyn Any = match &self.0 {
            AnyRow::Decide(row) => row,
            AnyRow::Choose(row) => row,
            AnyRow::Tag(row) => row,
            AnyRow::Score(row) => row,
            AnyRow::Filter(row) => row,
            AnyRow::Rank(row) => row,
            AnyRow::Find(row) => row,
            AnyRow::Recognize(row) => row,
            AnyRow::Relate(row) => row,
            AnyRow::Annotate(row) => row,
            _ => return Err(layer::abi_error()),
        };
        value
            .downcast_ref::<Row<F>>()
            .map(Row::outcome)
            .ok_or_else(layer::abi_error)
    }
    pub(crate) fn answer<F: Function>(&self) -> Result<&F::Answer, Error> {
        match self.typed::<F>()? {
            Outcome::Answered { answer, .. } => Ok(answer),
            Outcome::Failed { error } => Err(error.clone()),
            _ => Err(layer::abi_error()),
        }
    }
    pub(crate) fn detail<F: Function>(&self) -> Result<Option<&F::Detail>, Error> {
        match self.typed::<F>()? {
            Outcome::Answered { detail, .. } | Outcome::Unsure { detail, .. } => {
                Ok(detail.as_ref())
            }
            _ => Ok(None),
        }
    }
    pub(crate) fn status(&self) -> Result<thinkthen::results::Status, Error> {
        Ok(self.0.status())
    }
    pub(crate) fn probability(&self) -> Result<f64, Error> {
        Ok(self
            .0
            .probability()
            .map_or(f64::NAN, thinkthen::Probability::get))
    }
    pub(crate) fn error(&self) -> Result<Option<&Error>, Error> {
        Ok(self.0.error())
    }
}

pub(crate) unsafe fn project<T>(
    out: *mut T,
    error: *mut crate::HostError,
    read: impl FnOnce() -> Result<T, Error>,
) -> i32 {
    /* SAFETY: each export lends exclusive writable output slots until return. */
    unsafe {
        crate::exports::operation(error, || {
            out.write(read()?);
            Ok(crate::THINKTHEN_OK)
        })
    }
}
