#![cfg(test)]
//! The tests the published crate carries, as modules of one test program. The crate's
//! package includes this folder, so these modules use nothing outside the package.

#[cfg(feature = "command")]
#[path = "../support/mod.rs"]
mod support;

mod cli_version;
mod rank_bounds;
mod stream;
mod stub_local;
mod toolbox;
