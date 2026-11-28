//! The bytes of the database file: header, pages and records.

mod header;

pub use header::{has_sqlite3_magic, Header, TextEncoding, HEADER_SIZE, SQLITE3_MAGIC};
