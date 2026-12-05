//! rsqlite: the SQLite 3 database file format and SQL engine in Rust.
//!
//! See `README.md` for the goal and for the parts that exist.

mod btree;
mod cli;
mod db;
mod error;
mod exec;
mod format;
mod number;
mod schema;
mod sql;
mod storage;
mod value;

pub use btree::{
    compare_index_keys, delete_index_key, delete_row, index_local_payload_size, insert_index_key,
    insert_row, local_payload_size, max_rowid, page_header_offset, read_payload, IndexCell,
    IndexCursor, IndexPage, InteriorCell, LeafCell, TableCursor, TablePage,
};
pub use cli::run_cli;
pub use db::{display_value, Database};
pub use error::{Error, Result};
pub use exec::QueryResult;
pub use format::{
    decode_record, encode_record, has_sqlite3_magic, read_varint, varint_len, write_varint, Header,
    TextEncoding, HEADER_SIZE, REFERENCE_VERSION_NUMBER, SQLITE3_MAGIC,
};
pub use schema::{find_table, read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
pub use sql::{
    parse, parse_statement, AddColumn, Affinity, AggregateFunc, AlterAction, AlterTable, BinaryOp,
    Check, ColumnDef, ColumnDefault, CompareOp, Compound, CreateTable, Delete, Expr, FromClause,
    Insert, InsertSource, Join, JoinKind, OrderTerm, ResultColumn, SchemaName, Select, SetOp,
    Statement, TableRef, Update,
};
pub use storage::{FileStorage, MemStorage, Pager, Storage};
pub use value::Value;

#[cfg(test)]
extern crate self as rsqlite;
#[cfg(test)]
#[path = "../tests/it/reference.rs"]
#[allow(dead_code)]
mod reference;
