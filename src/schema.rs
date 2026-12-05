//! The schema of a database: its tables, indexes, views and triggers.

mod entry;

pub use entry::{find_table, read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
#[cfg(test)]
mod tests_read;
