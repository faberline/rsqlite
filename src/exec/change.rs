//! `DELETE` and `UPDATE`: a full scan of one table, then a change to each
//! row that the `WHERE` keeps.

use super::compare::apply_affinity;
use super::condition::Filter;
use super::expr::{bind, bind_condition, eval, Row, ROWID_NAMES};
use super::insert::{
    action_for, check_constraints, conflicts, fail, resolve_conflicts, stored_row,
};
use super::instead::{delete_view, find_view, update_view};
use super::keys::{delete_keys, insert_keys};
use super::returning::returning_rows;
use super::select::QueryResult;
use super::table::Table;
use super::trigger::{check_triggers, fire_triggers, row_triggers, Change};
use crate::btree::{delete_row, insert_new_row, replace_payload, TableCursor};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::read_schema;
use crate::sql::{Affinity, ConflictAction, Delete, Expr, TriggerTime, Update};
use crate::storage::Pager;
use crate::value::Value;

/// The rows of `table` that `filter` keeps: the rowid and the values of the
/// columns. The scan is complete before the first change.
fn matching(
    pager: &mut Pager,
    table: &Table,
    filter: &Option<Expr>,
) -> Result<Vec<(i64, Vec<Value>)>> {
    let filter = Filter::new(
        filter
            .as_ref()
            .map(|expr| bind_condition(expr, std::slice::from_ref(table), &mut None))
            .transpose()?,
    );
    // The terms that read nothing of the rows run once, before the rows.
    if !filter.constant_holds()? {
        return Ok(Vec::new());
    }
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
        if filter.row_holds(&row)? {
            rows.push((rowid, values));
        }
    }
    Ok(rows)
}

/// Run a `DELETE`.
/// With `RETURNING`, the result has the old values of each deleted row.
pub(crate) fn run_delete(pager: &mut Pager, delete: &Delete) -> Result<Option<QueryResult>> {
    run_delete_in(pager, delete, &[])
}

/// Run a `DELETE` while the triggers named in `running` run: they do not
/// fire again.
pub(crate) fn run_delete_in(
    pager: &mut Pager,
    delete: &Delete,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let entries = read_schema(pager)?;
    if let Some(view) = find_view(&entries, &delete.table) {
        return delete_view(pager, &entries, view, delete, running);
    }
    let table = Table::find(&entries, &delete.table)?;
    table.check_writable()?;
    // A bad `RETURNING` list fails before the first change.
    if let Some(items) = &delete.returning {
        returning_rows(&table, items, &[])?;
    }
    let change = Change::Delete;
    let before = row_triggers(
        &entries,
        &table.name,
        TriggerTime::Before,
        change,
        &[],
        running,
    )?;
    let after = row_triggers(
        &entries,
        &table.name,
        TriggerTime::After,
        change,
        &[],
        running,
    )?;
    check_triggers(&table, &before, change)?;
    check_triggers(&table, &after, change)?;
    let rows = matching(pager, &table, &delete.where_clause)?;
    let mut deleted = Vec::with_capacity(rows.len());
    for (rowid, snapshot) in rows {
        // A trigger may have changed or deleted this row: like SQLite, use
        // the row that is there now, and skip the rowid when it is gone.
        let values = if before.is_empty() && after.is_empty() {
            snapshot
        } else {
            match stored_row(pager, &table, rowid)? {
                Some(current) => current,
                None => continue,
            }
        };
        // A BEFORE trigger may change or delete the row: the keys to delete
        // are the keys of the row that is in the table now.
        let stored = if before.is_empty() {
            None
        } else {
            let old = Some((rowid, values.as_slice()));
            if !fire_triggers(pager, &table, &before, old, None, None, running)? {
                // `RAISE(IGNORE)`: the row stays.
                continue;
            }
            match stored_row(pager, &table, rowid)? {
                Some(current) => Some(current),
                None => continue,
            }
        };
        delete_keys(pager, &table, stored.as_deref().unwrap_or(&values), rowid)?;
        delete_row(pager, table.root_page, rowid)?;
        if !after.is_empty() {
            // OLD is the row from before the BEFORE triggers, as in SQLite.
            let old = Some((rowid, values.as_slice()));
            // After `RAISE(IGNORE)` the row stays deleted.
            fire_triggers(pager, &table, &after, old, None, None, running)?;
        }
        deleted.push((rowid, values));
    }
    match &delete.returning {
        Some(items) => Ok(Some(returning_rows(&table, items, &deleted)?)),
        None => Ok(None),
    }
}

/// Run an `UPDATE`. Each expression of `SET` sees the row from before the
/// statement. With `RETURNING`, the result has the new values of each
/// changed row.
pub(crate) fn run_update(pager: &mut Pager, update: &Update) -> Result<Option<QueryResult>> {
    run_update_in(pager, update, &[])
}

/// Run an `UPDATE` while the triggers named in `running` run: they do not
/// fire again.
pub(crate) fn run_update_in(
    pager: &mut Pager,
    update: &Update,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let entries = read_schema(pager)?;
    if let Some(view) = find_view(&entries, &update.table) {
        return update_view(pager, &entries, view, update, running);
    }
    let table = Table::find(&entries, &update.table)?;
    table.check_writable()?;
    // A bad `RETURNING` list fails before the first change.
    if let Some(items) = &update.returning {
        returning_rows(&table, items, &[])?;
    }
    // The target of each assignment: a column, or `None` for the rowid.
    let mut sets = Vec::new();
    for (name, expr) in &update.assignments {
        let target = set_target(&table, name)?;
        sets.push((target, bind(expr, std::slice::from_ref(&table))?));
    }
    let assigned: Vec<usize> = sets.iter().filter_map(|(target, _)| *target).collect();
    let set: Vec<String> = update
        .assignments
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let change = Change::Update;
    let before = row_triggers(
        &entries,
        &table.name,
        TriggerTime::Before,
        change,
        &set,
        running,
    )?;
    let after = row_triggers(
        &entries,
        &table.name,
        TriggerTime::After,
        change,
        &set,
        running,
    )?;
    check_triggers(&table, &before, change)?;
    check_triggers(&table, &after, change)?;
    // The changed rows, with the new rowid in the alias column.
    let mut written: Vec<(i64, Vec<Value>)> = Vec::new();
    // A plain UPDATE can replace a row too, through a constraint with REPLACE.
    let replacing = update.conflict == Some(ConflictAction::Replace)
        || (update.conflict.is_none() && table.can_replace());
    for (rowid, snapshot) in matching(pager, &table, &update.where_clause)? {
        // With `OR REPLACE`, an earlier row of this statement may have deleted
        // this rowid, or moved another row into it, and so may a trigger.
        // Like SQLite, use the row that is there now, and skip the rowid when
        // no row is there.
        let old = if replacing || !before.is_empty() || !after.is_empty() {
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
        // A BEFORE trigger may change or delete the row: the keys to delete
        // are the keys of the row that is in the table now.
        let stored = if before.is_empty() {
            None
        } else {
            let mut new_row = new.clone();
            if let Some(alias) = table.rowid_alias {
                new_row[alias] = Value::Integer(new_rowid);
            }
            let old_row = Some((rowid, old.as_slice()));
            let new_row = Some((new_rowid, new_row.as_slice()));
            let fired = fire_triggers(
                pager,
                &table,
                &before,
                old_row,
                new_row,
                update.conflict,
                running,
            );
            if !fired? {
                // `RAISE(IGNORE)`: the row keeps its values.
                continue;
            }
            let Some(current) = stored_row(pager, &table, rowid)? else {
                continue;
            };
            // A column that SET does not name takes the value that is there now.
            for (index, value) in current.iter().enumerate() {
                let named = sets.iter().any(|(target, _)| *target == Some(index));
                if !named && table.rowid_alias != Some(index) {
                    new[index] = value.clone();
                }
            }
            Some(current)
        };
        let stored = stored.as_deref().unwrap_or(&old);
        let new = (new_rowid, new);
        let Some(index_row) = replace_row(
            pager,
            &table,
            rowid,
            stored,
            new,
            &assigned,
            update.conflict,
        )?
        else {
            continue;
        };
        if !after.is_empty() {
            // OLD is the row from before the BEFORE triggers, as in SQLite.
            let old = Some((rowid, old.as_slice()));
            let new = Some((new_rowid, index_row.as_slice()));
            // After `RAISE(IGNORE)` the row stays changed.
            fire_triggers(pager, &table, &after, old, new, update.conflict, running)?;
        }
        written.push((new_rowid, index_row));
    }
    match &update.returning {
        Some(items) => Ok(Some(returning_rows(&table, items, &written)?)),
        None => Ok(None),
    }
}

/// The target of `SET name = ...` in `table`: a column, or `None` for the
/// rowid.
pub(super) fn set_target(table: &Table, name: &str) -> Result<Option<usize>> {
    match table.column_index(name) {
        Some(index) if table.rowid_alias == Some(index) => Ok(None),
        Some(index) => Ok(Some(index)),
        None if ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) => Ok(None),
        None => Err(Error::Sql(format!("no such column: {name}"))),
    }
}

/// Check the new row of a changed row and write it, as `UPDATE` does.
/// `rowid` is the row to change, `stored` its values in the table now (the
/// keys to delete), `new` the new rowid and values, `assigned` the columns
/// that `SET` names (for the NOT NULL check), `conflict` the action of the
/// statement. Returns the new row with the rowid in the alias column, or
/// `None` when `OR IGNORE` skips the row.
pub(super) fn replace_row(
    pager: &mut Pager,
    table: &Table,
    rowid: i64,
    stored: &[Value],
    new: (i64, Vec<Value>),
    assigned: &[usize],
    conflict: Option<ConflictAction>,
) -> Result<Option<Vec<Value>>> {
    let (new_rowid, mut new) = new;
    // All checks of this row run before its first write.
    for &index in assigned {
        let column = &table.columns[index];
        if new[index] == Value::Null && column.not_null {
            let action = action_for(conflict, column.not_null_conflict);
            if action == ConflictAction::Replace {
                new[index] = column.default_value()?;
            }
            if new[index] == Value::Null {
                if action == ConflictAction::Ignore {
                    return Ok(None);
                }
                let message = format!("NOT NULL constraint failed: {}.{}", table.name, column.name);
                return Err(fail(pager, action, Error::Sql(message)));
            }
        }
    }
    // The keys and the checks use the new row with its rowid in the alias column.
    let mut index_row = new.clone();
    if let Some(alias) = table.rowid_alias {
        index_row[alias] = Value::Integer(new_rowid);
    }
    if let Err(error) = check_constraints(table, new_rowid, &index_row) {
        // A CHECK has no action of its own: its action is the OR clause or ABORT.
        if conflict == Some(ConflictAction::Ignore) {
            return Ok(None);
        }
        let action = conflict.unwrap_or(ConflictAction::Abort);
        return Err(fail(pager, action, error));
    }
    // The rows that the new row conflicts with. The changed row itself is not one.
    let found = conflicts(pager, table, new_rowid, &index_row, Some(rowid))?;
    if !resolve_conflicts(pager, table, conflict, &found)? {
        return Ok(None);
    }
    // The old keys go first: an update that keeps a unique value must not
    // find its own old key.
    delete_keys(pager, table, stored, rowid)?;
    // The record has NULL in the place of the column that is the rowid.
    if let Some(alias) = table.rowid_alias {
        new[alias] = Value::Null;
    }
    let record = encode_record(&new);
    if new_rowid == rowid {
        // The row keeps its place: one read and one write of its page, when
        // the new cell fits. Else the row goes out and comes in again.
        if !replace_payload(pager, table.root_page, rowid, &record)? {
            delete_row(pager, table.root_page, rowid)?;
            insert_new_row(pager, table.root_page, rowid, &record)?;
        }
    } else {
        // The conflict check above found no row of the new rowid.
        insert_new_row(pager, table.root_page, new_rowid, &record)?;
        delete_row(pager, table.root_page, rowid)?;
    }
    // `conflicts` found each conflict and `resolve_conflicts` removed it.
    insert_keys(pager, table, &index_row, new_rowid, true)?;
    Ok(Some(index_row))
}
