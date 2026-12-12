//! The `ON CONFLICT` clauses of an `INSERT` (upsert).

use super::change::set_target;
use super::expr::{bind, bind_condition, Bound, ROWID_NAMES};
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

/// What one `ON CONFLICT` clause does with the row that conflicts.
pub(super) enum Action {
    Nothing,
    /// `DO UPDATE`: the target of each `SET` (a column, or `None` for the
    /// rowid) with its expression, and the `WHERE`. The expressions are
    /// bound to the table and then the excluded row.
    Update {
        sets: Vec<(Option<usize>, Bound)>,
        where_clause: Option<Bound>,
    },
}

/// One `ON CONFLICT` clause: its key and its action.
pub(super) struct UpsertClause {
    pub(super) key: UpsertKey,
    pub(super) action: Action,
}

/// The clauses `upserts` of an INSERT into `table`, in order. As in SQLite,
/// the targets of all clauses come first (a column that the table does not
/// have, a target that matches no key), then for each `DO UPDATE` clause
/// each assignment in order (its expression, then its name), then its
/// `WHERE`.
pub(super) fn upsert_clauses(table: &Table, upserts: &[Upsert]) -> Result<Vec<UpsertClause>> {
    let mut keys = Vec::with_capacity(upserts.len());
    for upsert in upserts {
        keys.push(match &upsert.target {
            None => UpsertKey::Any,
            Some(names) => target_key(table, names, upsert.target_where.as_ref())?,
        });
    }
    // `excluded.<column>` is the new row; a plain name is the row in the table.
    let excluded = Table {
        name: "excluded".into(),
        excluded: true,
        ..table.clone()
    };
    let tables = [table.clone(), excluded];
    let mut clauses = Vec::with_capacity(upserts.len());
    for (upsert, key) in upserts.iter().zip(keys) {
        let action = match &upsert.action {
            UpsertAction::Nothing => Action::Nothing,
            UpsertAction::Update {
                assignments,
                where_clause,
            } => {
                let mut sets = Vec::with_capacity(assignments.len());
                for (name, expr) in assignments {
                    let bound = bind(expr, &tables)?;
                    sets.push((set_target(table, name)?, bound));
                }
                let where_clause = match where_clause {
                    Some(expr) => Some(bind_condition(expr, &tables, &mut None)?),
                    None => None,
                };
                Action::Update { sets, where_clause }
            }
        };
        clauses.push(UpsertClause { key, action });
    }
    Ok(clauses)
}

/// The clause that takes a row whose conflicts are `found`, and the rowid
/// of the row that it acts on: the first clause with a target whose key is
/// the key of a conflict, else a clause without a target with the first
/// conflict, else `None`.
pub(super) fn choose(clauses: &[UpsertClause], found: &[Conflict]) -> Option<(usize, i64)> {
    let keyed = clauses.iter().enumerate().find_map(|(index, clause)| {
        let UpsertKey::Key(key) = &clause.key else {
            return None;
        };
        let conflict = found.iter().find(|conflict| conflict.1 == *key)?;
        Some((index, conflict.0))
    });
    keyed.or_else(|| {
        let index = clauses
            .iter()
            .position(|clause| clause.key == UpsertKey::Any)?;
        Some((index, found.first()?.0))
    })
}
