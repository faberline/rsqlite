//! `CREATE TRIGGER` and `DROP TRIGGER`: a trigger has a row in the schema
//! table and no pages. For each changed row, the BEFORE triggers fire before
//! the row is written and the AFTER triggers fire after it.

use std::cell::Cell;

use crate::btree::{delete_row, insert_new_row, next_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{
    parse_statement, ConflictAction, CreateTrigger, DropTrigger, Expr, ResultColumn, Select,
    Statement, TriggerEvent, TriggerTime,
};
use crate::storage::Pager;
use crate::value::Value;

use super::change::{run_delete_in, run_update_in};
use super::compound::run_compound;
use super::depth::{triggers_too_deep, MAX_TRIGGER_LEVELS};
use super::insert::{fail, run_insert_in};
use super::pseudo::{Pseudo, PseudoRow};
use super::select::run_select;
use super::table::{is_schema_table_name, Table};

thread_local! {
    /// The action of the `RAISE` whose error is on its way out of a trigger
    /// body. `fire_triggers` takes it.
    static RAISED: Cell<Option<ConflictAction>> = const { Cell::new(None) };
}

/// The error of `RAISE(action, message)`: the message is the error text,
/// and `fire_triggers` gets the action, which the public error has no place
/// for.
pub(crate) fn raise_error(action: ConflictAction, message: String) -> Error {
    RAISED.with(|raised| raised.set(Some(action)));
    Error::Sql(message)
}

/// The action of the last `RAISE`, which is then forgotten.
pub(crate) fn take_raised() -> Option<ConflictAction> {
    RAISED.with(Cell::take)
}

/// The change that fires a trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Insert,
    Delete,
    Update,
}

/// One BEFORE or AFTER trigger that fires for a change.
#[derive(Clone, Debug)]
pub(crate) struct RowTrigger {
    pub(crate) name: String,
    pub(crate) when: Option<Expr>,
    pub(crate) body: Vec<Statement>,
}

/// The triggers of the table `table` with the time `time` (BEFORE or AFTER)
/// that fire for `change`, in the order of SQLite: the largest schema rowid
/// (the newest trigger) first.
/// `set` has the column names of the `SET` list of an UPDATE (empty for
/// INSERT and DELETE): a trigger `UPDATE OF <columns>` fires only when one
/// of its columns is in `set`. A trigger whose name is in `running` is left
/// out: it runs already, and recursive triggers are off. Names compare with
/// the ASCII case ignored.
pub(crate) fn row_triggers(
    entries: &[SchemaEntry],
    table: &str,
    time: TriggerTime,
    change: Change,
    set: &[String],
    running: &[String],
) -> Result<Vec<RowTrigger>> {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let mut found = Vec::new();
    for entry in entries {
        if entry.kind != ObjectKind::Trigger || !same(&entry.table_name, table) {
            continue;
        }
        if running.iter().any(|name| same(name, &entry.name)) {
            continue;
        }
        // A trigger that rsqlite cannot parse makes its table read-only
        // (`Table::find`), so it does not reach this place.
        let parsed = entry.sql.as_deref().map(|sql| parse_statement(sql, 0));
        if let Some(Ok(Some((Statement::CreateTrigger(create), _)))) = parsed {
            if create.time == time && fires(&create.event, change, set) {
                let trigger = RowTrigger {
                    name: entry.name.clone(),
                    when: create.when,
                    body: create.body,
                };
                found.push((entry.rowid, trigger));
            }
        }
    }
    found.sort_by_key(|(rowid, _)| std::cmp::Reverse(*rowid));
    Ok(found.into_iter().map(|(_, trigger)| trigger).collect())
}

/// Whether a trigger of `event` fires for `change`, where `set` has the
/// column names of the `SET` list of an UPDATE.
fn fires(event: &TriggerEvent, change: Change, set: &[String]) -> bool {
    match (event, change) {
        (TriggerEvent::Insert, Change::Insert) | (TriggerEvent::Delete, Change::Delete) => true,
        (TriggerEvent::Update(columns), Change::Update) => {
            columns.is_empty()
                || columns
                    .iter()
                    .any(|column| set.iter().any(|name| name.eq_ignore_ascii_case(column)))
        }
        _ => false,
    }
}

/// Check the names of NEW and OLD in `triggers` before the first change, as
/// SQLite does when the statement starts: rewrite `WHEN` and each body
/// statement once with a row of NULLs.
pub(crate) fn check_triggers(table: &Table, triggers: &[RowTrigger], change: Change) -> Result<()> {
    let nulls = vec![Value::Null; table.columns.len()];
    let row = Some((0, nulls.as_slice()));
    let pseudo = Pseudo {
        table,
        new: if change == Change::Delete { None } else { row },
        old: if change == Change::Insert { None } else { row },
    };
    for trigger in triggers {
        if let Some(when) = &trigger.when {
            pseudo.expr(when)?;
        }
        for statement in &trigger.body {
            pseudo.statement(statement)?;
        }
    }
    Ok(())
}

/// Run `triggers` for one row, in order. `old` and `new` are the row
/// before and after the change (`None` for the OLD row of an INSERT and the
/// NEW row of a DELETE). For a BEFORE trigger, `new` is the row that the
/// statement is about to write. `conflict` is the `OR` clause of the statement that
/// made the change: when it has one, it replaces the `OR` clause of each
/// INSERT and UPDATE of the bodies. `running` has the names of the triggers
/// that run already.
///
/// Returns `true` when the triggers ran to their end, and `false` when
/// `RAISE(IGNORE)` stopped them: then the later triggers of the row do not
/// run, and a BEFORE trigger skips the row. `RAISE(ABORT)`, `RAISE(FAIL)` and
/// `RAISE(ROLLBACK)` give their message as an error with the effect of
/// `OR ABORT`, `OR FAIL` and `OR ROLLBACK`.
pub(crate) fn fire_triggers(
    pager: &mut Pager,
    table: &Table,
    triggers: &[RowTrigger],
    old: Option<PseudoRow>,
    new: Option<PseudoRow>,
    conflict: Option<ConflictAction>,
    running: &[String],
) -> Result<bool> {
    let pseudo = Pseudo { table, new, old };
    for trigger in triggers {
        // A value that an earlier error left is not from this trigger.
        take_raised();
        if let Err(error) = run_trigger(pager, &pseudo, trigger, conflict, running) {
            return match take_raised() {
                Some(ConflictAction::Ignore) => Ok(false),
                Some(action) => Err(fail(pager, action, error)),
                None => Err(error),
            };
        }
    }
    Ok(true)
}

/// Run one trigger for the row of `pseudo`: its `WHEN`, then each statement
/// of its body. See `fire_triggers`.
fn run_trigger(
    pager: &mut Pager,
    pseudo: &Pseudo,
    trigger: &RowTrigger,
    conflict: Option<ConflictAction>,
    running: &[String],
) -> Result<()> {
    // The check comes before the triggers of the body can run.
    if running.len() >= MAX_TRIGGER_LEVELS {
        return Err(triggers_too_deep());
    }
    if let Some(when) = &trigger.when {
        // `SELECT 1 WHERE <when>` runs the condition, so it can have a
        // subquery, and its `AND` and `OR` stop as in SQLite.
        let select = Select {
            columns: vec![ResultColumn::Expr {
                expr: Expr::Literal(Value::Integer(1)),
                alias: None,
                text: "1".to_string(),
            }],
            where_clause: Some(pseudo.expr(when)?),
            ..Select::default()
        };
        if run_select(pager, &select)?.rows.is_empty() {
            return Ok(());
        }
    }
    let mut inner = running.to_vec();
    inner.push(trigger.name.clone());
    for statement in &trigger.body {
        match pseudo.statement(statement)? {
            Statement::Insert(mut insert) => {
                insert.conflict = conflict.or(insert.conflict);
                run_insert_in(pager, &insert, &inner)?;
            }
            Statement::Update(mut update) => {
                update.conflict = conflict.or(update.conflict);
                run_update_in(pager, &update, &inner)?;
            }
            Statement::Delete(delete) => {
                run_delete_in(pager, &delete, &inner)?;
            }
            // Nobody reads the rows of a `SELECT` in a body, so, as in
            // SQLite, its `ORDER BY` is dropped before it is resolved: its
            // terms never run. `LIMIT` and `OFFSET` stay. See
            // `refuse_unread_raise` for a subquery in its `FROM`.
            Statement::Select(mut select) => {
                select.order_by.clear();
                super::subquery::refuse_unread_raise(&select)?;
                run_select(pager, &select)?;
            }
            // The same for each part of a compound `SELECT`.
            Statement::Compound(mut compound) => {
                compound.order_by.clear();
                super::subquery::refuse_unread_raise(&compound.first)?;
                for (_, part) in &compound.rest {
                    super::subquery::refuse_unread_raise(part)?;
                }
                run_compound(pager, &compound)?;
            }
            // The parser puts no other statement in a trigger body.
            _ => {
                let what = "this statement in a trigger body";
                return Err(Error::Unsupported(what.to_string()));
            }
        }
    }
    Ok(())
}

/// Run a `CREATE TRIGGER`: its row joins the schema.
pub(crate) fn run_create_trigger(pager: &mut Pager, create: &CreateTrigger) -> Result<()> {
    let name = &create.name;
    let table_name = &create.table;
    let entries = read_schema(pager)?;
    // The same order as SQLite: the table (or view) first, then the names,
    // then the table kind.
    let is_system = |name: &str| {
        name.get(..7)
            .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"))
    };
    let table = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(table_name));
    let is_view = entries
        .iter()
        .any(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(table_name));
    // The schema table has no row in the schema; every other missing name
    // is `no such table`, also a name that starts with `sqlite_`.
    if table.is_none() && !is_view && !is_schema_table_name(table_name) {
        return Err(Error::Sql(format!("no such table: main.{table_name}")));
    }
    if is_system(name) {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let taken = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Trigger && e.name.eq_ignore_ascii_case(name));
    if taken {
        if create.if_not_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("trigger {name} already exists")));
    }
    if is_system(table_name) {
        return Err(Error::Sql("cannot create trigger on system table".into()));
    }
    let refused = match (create.time, table.is_some()) {
        (TriggerTime::Instead, true) => Some(format!(
            "cannot create INSTEAD OF trigger on table: {table_name}"
        )),
        (TriggerTime::Before, false) => Some(format!(
            "cannot create BEFORE trigger on view: {table_name}"
        )),
        (TriggerTime::After, false) => {
            Some(format!("cannot create AFTER trigger on view: {table_name}"))
        }
        _ => None,
    };
    if let Some(message) = refused {
        return Err(Error::Sql(message));
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("trigger"),
        text(name),
        // The spelling of the statement, as SQLite stores it.
        text(table_name),
        Value::Integer(0),
        text(&create.sql),
    ];
    let rowid = next_rowid(pager, SCHEMA_ROOT_PAGE)?;
    insert_new_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// Run a `DROP TRIGGER`: its row leaves the schema.
pub(crate) fn run_drop_trigger(pager: &mut Pager, drop: &DropTrigger) -> Result<()> {
    let entries = read_schema(pager)?;
    let name = &drop.name;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Trigger && e.name.eq_ignore_ascii_case(name));
    if let Some(entry) = found {
        delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
        return pager.change_schema_cookie();
    }
    if drop.if_exists {
        return Ok(());
    }
    Err(Error::Sql(format!("no such trigger: {name}")))
}
