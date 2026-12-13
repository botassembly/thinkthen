#![cfg(test)]
//! The `thinkthen-ffi` integration tests, as modules of one test program, so a test
//! build links one program, not one per file. A file beside this folder is its own
//! program, and its first lines say why.

#[path = "../../../loopback/src/lib.rs"]
pub mod loopback;
#[path = "../support/mod.rs"]
mod support;

mod consumer;
mod error_classes;
mod error_families;
mod general_call;
mod interface;
mod one_record_throughput;
mod records_at_open;
mod request_limit;
mod row_json;
mod shared_interface;
mod span_offsets;
mod sql_arguments;
mod sql_config;
mod sql_values;
mod table_columns;
mod toolbox_names;
mod typed_projection;
mod usage;
