//! The executor: it runs a parsed statement on a database.

mod compare;
mod expr;
mod select;
mod table;

pub(crate) use compare::number_to_text;
pub(crate) use select::run_select;
pub use select::QueryResult;
