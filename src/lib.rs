//! rsqlite: the SQLite 3 database file format and SQL engine in Rust.
//!
//! See `README.md` for the goal and for the parts that exist.

mod btree;
mod cli;
mod db;
mod error;
mod exec;
mod format;
#[cfg(fuzzing)]
pub mod fuzzing;
mod number;
mod schema;
mod sql;
mod storage;
mod value;

pub use cli::run_cli;
pub use db::{display_value, Database};
pub use error::{Error, Result};
pub use exec::QueryResult;
pub use format::{has_sqlite3_magic, REFERENCE_VERSION_NUMBER};
pub use storage::{FileStorage, MemStorage, Storage};
pub use value::Value;

#[cfg(test)]
extern crate self as rsqlite;
#[cfg(test)]
#[path = "../tests/it/reference.rs"]
#[allow(dead_code)]
mod reference;
