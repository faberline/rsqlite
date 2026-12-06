//! The schema of a database: its tables, indexes, views and triggers.

mod entry;

#[cfg(test)]
pub use entry::find_table;
pub use entry::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
#[cfg(test)]
mod tests_read;
