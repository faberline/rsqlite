//! INSTEAD OF triggers: an INSERT, UPDATE or DELETE on a view runs them for each row of the change, and changes nothing itself.

use super::change::set_target;
use super::compare::apply_affinity;
use super::condition::Filter;
use super::expr::{bind, bind_condition, eval, Row};
use super::insert::{source_rows, targets, Target};
use super::select::{QueryResult, Rows};
use super::table::Table;
use super::trigger::{check_triggers, fire_triggers, row_triggers, Change, RowTrigger};
use super::view::view_rows;
use super::with::Context;
use crate::error::{Error, Result};
use crate::schema::{ObjectKind, SchemaEntry};
use crate::sql::{Delete, Expr, Insert, TriggerTime, Update};
use crate::storage::Pager;
use crate::value::Value;

/// The view `name` in `entries`, when `name` is a view.
pub(super) fn find_view<'a>(entries: &'a [SchemaEntry], name: &str) -> Option<&'a SchemaEntry> {
    entries
        .iter()
        .find(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(name))
}

/// The error of a `RETURNING` clause on a view.
fn returning_on_a_view() -> Error {
    Error::Unsupported("RETURNING on a view".into())
}

/// Run an `INSERT` on the view `view`: its `INSTEAD OF INSERT` triggers
/// fire once for each row, with `NEW` the values as written.
pub(super) fn insert_view(
    pager: &mut Pager,
    entries: &[SchemaEntry],
    view: &SchemaEntry,
    insert: &Insert,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let triggers = instead_triggers(entries, view, Change::Insert, &[], running)?;
    if !insert.upserts.is_empty() {
        return Err(Error::Sql("cannot UPSERT a view".into()));
    }
    if insert.returning.is_some() {
        return Err(returning_on_a_view());
    }
    let (table, _) = view_table(pager, view)?;
    let targets = targets(&table, insert)?;
    check_triggers(&table, &triggers, Change::Insert)?;
    let rows = source_rows(pager, &table, insert, targets.len())?;
    for row in rows {
        let mut new = vec![Value::Null; table.columns.len()];
        for (target, value) in targets.iter().zip(row) {
            // A value for the rowid is dropped: a view has no rowid.
            if let Target::Column(index) = target {
                new[*index] = value;
            }
        }
        // `RAISE(IGNORE)` ends the triggers of this row only.
        fire_triggers(
            pager,
            &table,
            &triggers,
            None,
            Some((0, new.as_slice())),
            insert.conflict,
            running,
        )?;
    }
    Ok(None)
}

/// Run an `UPDATE` on the view `view`: its `INSTEAD OF UPDATE` triggers
/// fire once for each row of the view that `WHERE` keeps.
pub(super) fn update_view(
    pager: &mut Pager,
    entries: &[SchemaEntry],
    view: &SchemaEntry,
    update: &Update,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let set: Vec<String> = update
        .assignments
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let triggers = instead_triggers(entries, view, Change::Update, &set, running)?;
    if update.returning.is_some() {
        return Err(returning_on_a_view());
    }
    let (table, rows) = view_table(pager, view)?;
    let mut sets = Vec::new();
    for (name, expr) in &update.assignments {
        let target = set_target(&table, name)?;
        sets.push((target, bind(expr, std::slice::from_ref(&table))?));
    }
    check_triggers(&table, &triggers, Change::Update)?;
    for old in kept_rows(&table, rows, &update.where_clause)? {
        let row = Row {
            rowids: &[None],
            values: &old,
            inner: None,
        };
        let mut new = old.clone();
        for (target, expr) in &sets {
            let value = eval(expr, &row)?;
            // A `None` target is the rowid: a view has none.
            if let Some(index) = target {
                new[*index] = apply_affinity(value, table.columns[*index].affinity);
            }
        }
        fire_triggers(
            pager,
            &table,
            &triggers,
            Some((0, old.as_slice())),
            Some((0, new.as_slice())),
            update.conflict,
            running,
        )?;
    }
    Ok(None)
}

/// Run a `DELETE` on the view `view`: its `INSTEAD OF DELETE` triggers
/// fire once for each row of the view that `WHERE` keeps.
pub(super) fn delete_view(
    pager: &mut Pager,
    entries: &[SchemaEntry],
    view: &SchemaEntry,
    delete: &Delete,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let triggers = instead_triggers(entries, view, Change::Delete, &[], running)?;
    if delete.returning.is_some() {
        return Err(returning_on_a_view());
    }
    let (table, rows) = view_table(pager, view)?;
    check_triggers(&table, &triggers, Change::Delete)?;
    for old in kept_rows(&table, rows, &delete.where_clause)? {
        let old = Some((0, old.as_slice()));
        fire_triggers(pager, &table, &triggers, old, None, None, running)?;
    }
    Ok(None)
}

/// The triggers of `view` for `change` that fire, or the error of SQLite when
/// the view has no matching trigger. As in SQLite, a matching trigger that
/// runs already counts for that check, but it does not fire again: a body
/// statement that writes its own view passes the checks of the statement and
/// then changes nothing.
fn instead_triggers(
    entries: &[SchemaEntry],
    view: &SchemaEntry,
    change: Change,
    set: &[String],
    running: &[String],
) -> Result<Vec<RowTrigger>> {
    let time = TriggerTime::Instead;
    let matching = row_triggers(entries, &view.name, time, change, set, &[])?;
    if matching.is_empty() {
        let message = format!("cannot modify {} because it is a view", view.name);
        return Err(Error::Sql(message));
    }
    let running = |name: &str| running.iter().any(|r| r.eq_ignore_ascii_case(name));
    Ok(matching
        .into_iter()
        .filter(|trigger| !running(&trigger.name))
        .collect())
}

/// The view as a table, and its rows.
fn view_table(pager: &mut Pager, view: &SchemaEntry) -> Result<(Table, Rows)> {
    let (names, affinities, rows) = view_rows(pager, view, &mut Context::default())?;
    Ok((Table::view(&view.name, &names, &affinities), rows))
}

/// The rows of the view that `filter` keeps, in view order.
fn kept_rows(table: &Table, rows: Rows, filter: &Option<Expr>) -> Result<Vec<Vec<Value>>> {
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
    let mut kept = Vec::new();
    for (_, values) in rows {
        let row = Row {
            rowids: &[None],
            values: &values,
            inner: None,
        };
        if filter.row_holds(&row)? {
            kept.push(values);
        }
    }
    Ok(kept)
}
