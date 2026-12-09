//! `DELETE` and `UPDATE`: a full scan of one table, then a change to each
//! row that the `WHERE` keeps.

use super::compare::{apply_affinity, truth};
use super::expr::{bind, eval, Row, ROWID_NAMES};
use super::index::unique_failed;
use super::insert::{
    check_constraints, conflicts, delete_conflicting, fail, stored_row, unique_error,
};
use super::keys::{delete_keys, insert_keys};
use super::returning::returning_rows;
use super::select::QueryResult;
use super::table::Table;
use crate::btree::{delete_row, insert_row, TableCursor};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::read_schema;
use crate::sql::{Affinity, ConflictAction, Delete, Expr, Update};
use crate::storage::Pager;
use crate::value::Value;

/// The rows of `table` that `filter` keeps: the rowid and the values of the
/// columns. The scan is complete before the first change.
fn matching(
    pager: &mut Pager,
    table: &Table,
    filter: &Option<Expr>,
) -> Result<Vec<(i64, Vec<Value>)>> {
    let filter = match filter {
        Some(expr) => Some(bind(expr, std::slice::from_ref(table))?),
        None => None,
    };
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(table.root_page);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let values = table.row(rowid, decode_record(&payload, encoding)?)?;
        let row = Row {
            rowids: &[Some(rowid)],
            values: &values,
            inner: None,
        };
        let keep = match &filter {
            Some(f) => truth(&eval(f, &row)?) == Some(true),
            None => true,
        };
        if keep {
            rows.push((rowid, values));
        }
    }
    Ok(rows)
}

/// Run a `DELETE`.
/// With `RETURNING`, the result has the old values of each deleted row.
pub(crate) fn run_delete(pager: &mut Pager, delete: &Delete) -> Result<Option<QueryResult>> {
    let table = Table::find_for_change(&read_schema(pager)?, &delete.table)?;
    table.check_writable()?;
    // A bad `RETURNING` list fails before the first change.
    if let Some(items) = &delete.returning {
        returning_rows(&table, items, &[])?;
    }
    let rows = matching(pager, &table, &delete.where_clause)?;
    for (rowid, values) in &rows {
        delete_keys(pager, &table, values, *rowid)?;
        delete_row(pager, table.root_page, *rowid)?;
    }
    match &delete.returning {
        Some(items) => Ok(Some(returning_rows(&table, items, &rows)?)),
        None => Ok(None),
    }
}

/// Run an `UPDATE`. Each expression of `SET` sees the row from before the
/// statement. With `RETURNING`, the result has the new values of each
/// changed row.
pub(crate) fn run_update(pager: &mut Pager, update: &Update) -> Result<Option<QueryResult>> {
    let table = Table::find_for_change(&read_schema(pager)?, &update.table)?;
    table.check_writable()?;
    // A bad `RETURNING` list fails before the first change.
    if let Some(items) = &update.returning {
        returning_rows(&table, items, &[])?;
    }
    // The target of each assignment: a column, or `None` for the rowid.
    let mut sets = Vec::new();
    for (name, expr) in &update.assignments {
        let target = match table.column_index(name) {
            Some(index) if table.rowid_alias == Some(index) => None,
            Some(index) => Some(index),
            None if ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) => None,
            None => return Err(Error::Sql(format!("no such column: {name}"))),
        };
        sets.push((target, bind(expr, std::slice::from_ref(&table))?));
    }
    // The changed rows, with the new rowid in the alias column.
    let mut written: Vec<(i64, Vec<Value>)> = Vec::new();
    for (rowid, snapshot) in matching(pager, &table, &update.where_clause)? {
        // With `OR REPLACE`, an earlier row of this statement may have deleted
        // this rowid, or moved another row into it. Like SQLite, use the row
        // that is there now, and skip the rowid when no row is there.
        let old = if update.conflict == ConflictAction::Replace {
            match stored_row(pager, &table, rowid)? {
                Some(current) => current,
                None => continue,
            }
        } else {
            snapshot
        };
        let row = Row {
            rowids: &[Some(rowid)],
            values: &old,
            inner: None,
        };
        let mut new = old.clone();
        let mut new_rowid = Value::Integer(rowid);
        for (target, expr) in &sets {
            match target {
                Some(index) => {
                    new[*index] = apply_affinity(eval(expr, &row)?, table.columns[*index].affinity)
                }
                None => new_rowid = apply_affinity(eval(expr, &row)?, Affinity::Integer),
            }
        }
        let Value::Integer(new_rowid) = new_rowid else {
            return Err(Error::Sql("datatype mismatch".to_string()));
        };
        // All checks of this row run before its first write.
        let mut skip = false;
        for index in sets.iter().filter_map(|(target, _)| *target) {
            let column = &table.columns[index];
            if new[index] == Value::Null && column.not_null {
                if update.conflict == ConflictAction::Replace {
                    new[index] = column.default_value()?;
                }
                if new[index] == Value::Null {
                    if update.conflict == ConflictAction::Ignore {
                        skip = true;
                        break;
                    }
                    let message =
                        format!("NOT NULL constraint failed: {}.{}", table.name, column.name);
                    return Err(fail(pager, update.conflict, Error::Sql(message)));
                }
            }
        }
        if skip {
            continue;
        }
        // The keys and the checks use the new row with its rowid in the alias column.
        let mut index_row = new.clone();
        if let Some(alias) = table.rowid_alias {
            index_row[alias] = Value::Integer(new_rowid);
        }
        if let Err(error) = check_constraints(&table, new_rowid, &index_row) {
            if update.conflict == ConflictAction::Ignore {
                continue;
            }
            return Err(fail(pager, update.conflict, error));
        }
        // The rows that the new row conflicts with. The changed row itself is not one.
        let found = conflicts(pager, &table, new_rowid, &index_row, Some(rowid))?;
        if !found.is_empty() {
            match update.conflict {
                ConflictAction::Ignore => continue,
                ConflictAction::Replace => {
                    let rowids: Vec<i64> = found.iter().map(|(other, _)| *other).collect();
                    delete_conflicting(pager, &table, &rowids)?;
                }
                _ => {
                    let error = match &found[0].1 {
                        None => unique_error(&table),
                        Some(columns) => unique_failed(&table, columns),
                    };
                    return Err(fail(pager, update.conflict, error));
                }
            }
        }
        // The old keys go first: an update that keeps a unique value must not
        // find its own old key.
        delete_keys(pager, &table, &old, rowid)?;
        // The record has NULL in the place of the column that is the rowid.
        if let Some(alias) = table.rowid_alias {
            new[alias] = Value::Null;
        }
        let record = encode_record(&new);
        if new_rowid == rowid {
            delete_row(pager, table.root_page, rowid)?;
            insert_row(pager, table.root_page, rowid, &record)?;
        } else {
            // The conflict check above found no row of the new rowid.
            let inserted = insert_row(pager, table.root_page, new_rowid, &record)?;
            debug_assert!(
                inserted,
                "the conflict check found no row of rowid {new_rowid}"
            );
            delete_row(pager, table.root_page, rowid)?;
        }
        insert_keys(pager, &table, &index_row, new_rowid)?;
        written.push((new_rowid, index_row));
    }
    match &update.returning {
        Some(items) => Ok(Some(returning_rows(&table, items, &written)?)),
        None => Ok(None),
    }
}
