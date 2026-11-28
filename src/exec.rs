//! The executor: it runs a parsed statement on a database.

mod compare;
mod create;
mod expr;
mod insert;
mod select;
mod table;

pub(crate) use compare::number_to_text;
pub(crate) use create::run_create_table;
pub(crate) use insert::run_insert;
pub(crate) use select::run_select;
pub use select::QueryResult;
