//! `PRAGMA journal_mode`: the mode of the database file.

use super::select::QueryResult;
use crate::error::Result;
use crate::storage::Pager;
use crate::value::Value;

/// The mode of the database as one row: `wal` when bytes 18 and 19 of its
/// header are 2, else `delete`. A database that does not exist yet is `delete`.
pub(crate) fn read_journal_mode(pager: &mut Pager) -> QueryResult {
    let header = pager.header();
    let mode = if (header.write_version, header.read_version) == (2, 2) {
        "wal"
    } else {
        "delete"
    };
    QueryResult {
        columns: vec!["journal_mode".to_string()],
        rows: vec![vec![Value::Text(mode.to_string())]],
    }
}

/// Switch the database to WAL mode (`wal`) or to the rollback journal.
pub(crate) fn set_journal_mode(pager: &mut Pager, wal: bool) -> Result<()> {
    pager.set_journal_mode(wal)
}
