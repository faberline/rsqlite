//! The executor: it runs a parsed statement on a database.

mod aggregate;
mod arith;
mod change;
mod compare;
mod create;
mod expr;
pub(crate) mod function;
mod insert;
mod pattern;
mod select;
mod table;

pub(crate) use change::{run_delete, run_update};
pub(crate) use compare::number_to_text;
pub(crate) use compare::{compare_values, convert_for_affinity};
pub(crate) use create::run_create_table;
pub(crate) use insert::run_insert;
pub(crate) use select::run_select;
pub use select::QueryResult;
