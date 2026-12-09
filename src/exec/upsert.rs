//! The `ON CONFLICT` clauses of an `INSERT` (upsert).

use super::expr::{bind, ROWID_NAMES};
use super::insert::Conflict;
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Expr, Upsert, UpsertAction};

/// The key that one `ON CONFLICT` clause names.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum UpsertKey {
    /// A clause without a target: every key.
    Any,
    /// The rowid key (`None`) or the columns of one `UNIQUE` index, as in
    /// the second field of `Conflict`.
    Key(Option<Vec<usize>>),
}

/// One term of a target: the rowid, or a column by its position.
#[derive(Clone, Copy, PartialEq)]
enum Term {
    Rowid,
    Column(usize),
}

/// The term that the name `name` of a target gives in `table`. A column
/// name wins over a name of the rowid.
fn term(table: &Table, name: &str) -> Result<Term> {
    match table.column_index(name) {
        Some(index) if table.rowid_alias == Some(index) => Ok(Term::Rowid),
        Some(index) => Ok(Term::Column(index)),
        None if ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) => Ok(Term::Rowid),
        None => Err(Error::Sql(format!("no such column: {name}"))),
    }
}

/// The key of `table` that the target `names` matches. As in SQLite, the
/// names of the target come first, then the names of the target `WHERE`
/// (`target_where`), then the match.
fn target_key(table: &Table, names: &[String], target_where: Option<&Expr>) -> Result<UpsertKey> {
    let terms = names
        .iter()
        .map(|name| term(table, name))
        .collect::<Result<Vec<Term>>>()?;
    if let Some(expr) = target_where {
        bind(expr, std::slice::from_ref(table))?;
    }
    if terms == [Term::Rowid] {
        return Ok(UpsertKey::Key(None));
    }
    let columns: Vec<usize> = terms
        .iter()
        .filter_map(|term| match term {
            Term::Column(index) => Some(*index),
            Term::Rowid => None,
        })
        .collect();
    let index = table.indexes.iter().find(|index| {
        columns.len() == terms.len()
            && index.unique
            && index.columns.len() == columns.len()
            && index.columns.iter().all(|column| columns.contains(column))
    });
    match index {
        Some(index) => Ok(UpsertKey::Key(Some(index.columns.clone()))),
        None => Err(Error::Sql(
            "ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint".into(),
        )),
    }
}

/// The keys of the clauses `upserts` of an INSERT into `table`, in order.
/// Errors: a column that the table does not have; a target that matches no
/// key; a `DO UPDATE` clause (unsupported until #281).
pub(super) fn upsert_keys(table: &Table, upserts: &[Upsert]) -> Result<Vec<UpsertKey>> {
    let mut keys = Vec::with_capacity(upserts.len());
    for upsert in upserts {
        keys.push(match &upsert.target {
            None => UpsertKey::Any,
            Some(names) => target_key(table, names, upsert.target_where.as_ref())?,
        });
        if let UpsertAction::Update { .. } = upsert.action {
            return Err(Error::Unsupported("ON CONFLICT DO UPDATE".into()));
        }
    }
    Ok(keys)
}

/// Whether one of the clauses skips a row whose conflicts are `found`.
pub(super) fn skips(keys: &[UpsertKey], found: &[Conflict]) -> bool {
    keys.iter().any(|key| match key {
        UpsertKey::Any => !found.is_empty(),
        UpsertKey::Key(key) => found.iter().any(|conflict| conflict.1 == *key),
    })
}
