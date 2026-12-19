#![doc = include_str!("README.md")]

mod children;
#[cfg(test)]
mod children_tests;
#[cfg(feature = "command")]
mod entry;
#[cfg(feature = "command")]
mod pipeline;

pub(crate) use children::OwnedChild;
#[cfg(feature = "command")]
pub(crate) use children::force_cleanup;
#[cfg(feature = "command")]
pub(crate) use entry::{RunEntry, load, names_entry};
#[cfg(feature = "command")]
pub(crate) use pipeline::{RunCompletion, execute};
