//! rsqlite: the SQLite 3 database file format and SQL engine in Rust.
//!
//! See `README.md` for the goal and for the parts that exist.

mod error;
mod format;
mod storage;

pub use error::{Error, Result};
pub use format::{has_sqlite3_magic, Header, TextEncoding, HEADER_SIZE, SQLITE3_MAGIC};
pub use storage::{FileStorage, MemStorage, Pager, Storage};
