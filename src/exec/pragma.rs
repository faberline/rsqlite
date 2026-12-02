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

/// `PRAGMA wal_checkpoint`: copy the WAL to the database file. The result is
/// one row: `busy`, `log` and `checkpointed`. A database that is not in WAL
/// mode gives `0, -1, -1` and changes nothing. In WAL mode the TRUNCATE mode
/// gives `0, 0, 0`, as the reference does, and the other modes give the frame
/// count `n` as `0, n, n`.
pub(crate) fn wal_checkpoint(pager: &mut Pager, truncate: bool) -> Result<QueryResult> {
    pager.refresh()?;
    let frames = match pager.wal_frames() {
        None => None,
        Some(_) if truncate => pager.checkpoint_truncate()?,
        Some(_) => pager.checkpoint()?,
    };
    let (log, checkpointed) = match frames {
        None => (-1, -1),
        Some(_) if truncate => (0, 0),
        Some(n) => (i64::from(n), i64::from(n)),
    };
    Ok(QueryResult {
        columns: vec![
            "busy".to_string(),
            "log".to_string(),
            "checkpointed".to_string(),
        ],
        rows: vec![vec![
            Value::Integer(0),
            Value::Integer(log),
            Value::Integer(checkpointed),
        ]],
    })
}

/// Switch the database to WAL mode (`wal` true) or to the rollback journal.
pub(crate) fn set_journal_mode(pager: &mut Pager, wal: bool) -> Result<()> {
    pager.set_journal_mode(wal)
}
