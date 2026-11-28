//! The bytes of the database file: header, pages and records.

mod header;
mod record;
mod varint;

pub use header::{
    has_sqlite3_magic, Header, TextEncoding, HEADER_SIZE, REFERENCE_VERSION_NUMBER, SQLITE3_MAGIC,
};
pub use record::{decode_record, encode_record};
pub use varint::{read_varint, varint_len, write_varint};
