//! rsqlite: the SQLite 3 database file format and SQL engine in Rust.
//!
//! See `README.md` for the goal and for the parts that exist.

mod error;
mod format;
mod storage;
mod value;

pub use error::{Error, Result};
pub use format::{
    decode_record, has_sqlite3_magic, read_varint, varint_len, write_varint, Header, TextEncoding,
    HEADER_SIZE, SQLITE3_MAGIC,
};
pub use storage::{FileStorage, MemStorage, Pager, Storage};
pub use value::Value;
