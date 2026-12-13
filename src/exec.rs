//! The executor: it runs a parsed statement on a database.

mod aggregate;
mod alter;
mod arith;
mod cast;
mod change;
mod compare;
mod compound;
mod condition;
mod create;
mod depth;
mod drop;
mod expr;
pub(crate) mod function;
mod index;
mod insert;
mod instead;
mod keys;
mod lookup;
mod pattern;
mod pragma;
mod pseudo;
mod recursive;
mod returning;
mod select;
mod subquery;
mod table;
mod trigger;
mod upsert;
mod vacuum;
mod view;
mod with;

pub(crate) use alter::run_alter_table;
pub(crate) use change::{run_delete, run_update};
pub(crate) use compare::number_to_text;
pub(crate) use compare::{compare_values, convert_for_affinity};
pub(crate) use compound::run_compound;
pub(crate) use create::run_create_table;
pub(crate) use drop::run_drop_table;
pub(crate) use index::{run_create_index, run_drop_index};
pub(crate) use insert::run_insert;
pub(crate) use pragma::{journal_mode_is_wal, read_journal_mode, set_journal_mode, wal_checkpoint};
pub(crate) use select::run_select;
pub use select::QueryResult;
pub(crate) use table::is_temp_schema_name;
pub(crate) use trigger::{run_create_trigger, run_drop_trigger};
pub(crate) use vacuum::run_vacuum;
pub(crate) use view::{run_create_view, run_drop_view};

#[cfg(test)]
mod tests_compound;
#[cfg(test)]
mod tests_drop;
#[cfg(test)]
mod tests_index;
#[cfg(test)]
mod tests_keys;
#[cfg(test)]
mod tests_lookup;
#[cfg(test)]
mod tests_returning;
#[cfg(test)]
mod tests_trigger;
#[cfg(test)]
mod tests_upsert;
#[cfg(test)]
mod tests_view;
#[cfg(test)]
mod tests_virtual;
