//! `PRAGMA journal_mode`: read the journal mode of the database, or switch it.

use crate::error::Result;
use crate::storage::Pager;
use crate::value::Value;

use super::select::QueryResult;

/// True when the database is in WAL mode. A database that does not exist
/// yet is in the rollback-journal mode.
pub(crate) fn journal_mode_is_wal(pager: &Pager) -> bool {
    let header = pager.header();
    (header.write_version, header.read_version) == (2, 2)
}

/// The result of `PRAGMA journal_mode`: one row with the mode, `wal` or `delete`.
pub(crate) fn read_journal_mode(pager: &Pager) -> QueryResult {
    let mode = if journal_mode_is_wal(pager) {
        "wal"
    } else {
        "delete"
    };
    QueryResult {
        columns: vec!["journal_mode".to_string()],
        rows: vec![vec![Value::Text(mode.to_string())]],
    }
}

/// Switch the database to WAL mode (`wal` true) or to the rollback journal.
pub(crate) fn set_journal_mode(pager: &mut Pager, wal: bool) -> Result<()> {
    pager.set_journal_mode(wal)
}
