//! The shared C library that the other languages and the databases load.
//!
//! It exports the general call (`thinkthen_general_open` and the functions
//! beside it), which takes a request as JSON and gives each result as JSON,
//! the typed C functions that C and C++ programs use, and the SQL functions
//! for the database extensions. The headers in `include/` are generated from
//! these exports.
#[cfg(all(feature = "fixture-routing", not(debug_assertions)))]
compile_error!("fixture routing cannot enter a production release build");
mod builders;
mod c_detail_views;
mod c_row_details;
pub use c_detail_views::*;
mod c_rows;
#[cfg(test)]
mod c_rows_tests;
pub use c_row_details::*;
pub use c_rows::*;
mod direct;
mod exports;
mod finite;
mod general;
mod memory;
#[cfg(test)]
mod memory_prefix_tests;
mod original;
#[cfg(test)]
mod reuse_tests;
mod row;
mod single;
mod sql;
mod table;
mod usage;
mod values;
pub use builders::*;
pub use direct::*;
pub use exports::*;
pub use finite::*;
pub use general::*;
pub use memory::{
    Buffer, CallHandle, ClientHandle, HostError, HostRow, QuestionHandle, SettingsHandle,
    ToolboxHandle,
};
pub use original::{RecordView, thinkthen_row_original};
pub use single::*;
pub use sql::*;
pub use table::*;
pub use usage::*;
pub use values::*;

#[cfg(all(feature = "fixture-routing", debug_assertions))]
mod fixture;
#[cfg(all(feature = "fixture-routing", debug_assertions))]
mod fixture_routes;
#[cfg(all(feature = "fixture-routing", debug_assertions))]
pub use fixture::*;

fn engine(settings: thinkthen::Settings) -> Result<thinkthen::Engine, thinkthen::Error> {
    #[cfg(all(feature = "fixture-routing", debug_assertions))]
    let settings = fixture_routes::settings(settings)?;
    settings.engine(|name| std::env::var(name).ok())
}
