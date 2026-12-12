//! `INSERT`: new rows in one table.

use super::change::replace_row;
use super::compare::{apply_affinity, truth};
use super::condition::holds;
use super::expr::Bound;
use super::expr::{bind, eval, Row, ROWID_NAMES};
use super::index::unique_failed;
use super::instead::{find_view, insert_view};
use super::keys::{delete_keys, find_unique_conflicts, insert_keys};
use super::returning::returning_rows;
use super::select::{run_select, QueryResult};
use super::table::Table;
use super::trigger::{check_triggers, fire_triggers, row_triggers, Change, RowTrigger};
use super::upsert::{choose, upsert_clauses, Action, UpsertClause, UpsertKey};
use crate::btree::{delete_row, insert_row, max_rowid, TableCursor};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::{read_schema, ObjectKind};
use crate::sql::{Affinity, ConflictAction, Insert, InsertSource, TriggerTime, UpsertAction};
use crate::storage::{OnError, Pager};
use crate::value::Value;

/// The place that one value of a row goes to.
#[derive(Clone, Copy)]
pub(super) enum Target {
    Column(usize),
    Rowid,
}

/// The targets of the values of a row, from the column list of the INSERT.
pub(super) fn targets(table: &Table, insert: &Insert) -> Result<Vec<Target>> {
    let Some(names) = &insert.columns else {
        return Ok((0..table.columns.len()).map(Target::Column).collect());
    };
    let mut targets = Vec::new();
    for name in names {
        targets.push(match table.column_index(name) {
            Some(index) => Target::Column(index),
            None if ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) => Target::Rowid,
            None => {
                let message = format!("table {} has no column named {name}", table.name);
                return Err(Error::Sql(message));
            }
        });
    }
    Ok(targets)
}

/// The number of values of a row (or of the result columns of a `SELECT`)
/// must agree with the targets.
fn check_counts(table: &Table, insert: &Insert, count: usize, targets: usize) -> Result<()> {
    // `DEFAULT VALUES` has an empty column list and no values.
    let message = match &insert.columns {
        _ if count == targets => return Ok(()),
        Some(_) => format!("{count} values for {targets} columns"),
        None => format!(
            "table {} has {targets} columns but {count} values were supplied",
            table.name
        ),
    };
    Err(Error::Sql(message))
}

/// The rowid that a value gives. NULL gives none: the table makes one.
fn explicit_rowid(value: Value) -> Result<Option<i64>> {
    match apply_affinity(value, Affinity::Integer) {
        Value::Null => Ok(None),
        Value::Integer(rowid) => Ok(Some(rowid)),
        _ => Err(Error::Sql("datatype mismatch".to_string())),
    }
}

/// The error for a rowid that is in the table.
pub(super) fn unique_error(table: &Table) -> Error {
    let alias = table
        .rowid_alias
        .map(|alias| table.columns[alias].name.as_str());
    let column = alias.unwrap_or("rowid");
    Error::Sql(format!("UNIQUE constraint failed: {}.{column}", table.name))
}

/// Check the `CHECK` constraints of the table for one row, in the order of
/// the statement. A check that gives false fails; NULL passes.
pub(super) fn check_constraints(table: &Table, rowid: i64, values: &[Value]) -> Result<()> {
    let row = Row {
        rowids: &[Some(rowid)],
        values,
        inner: None,
    };
    for check in &table.checks {
        let bound = bind(&check.expr, std::slice::from_ref(table))?;
        if truth(&eval(&bound, &row)?) == Some(false) {
            let name = check.name.as_deref().unwrap_or(&check.text);
            return Err(Error::Sql(format!("CHECK constraint failed: {name}")));
        }
    }
    Ok(())
}

/// Run an `INSERT`. The rows come first, all of them: a `SELECT` is read
/// to the end before the first row is written, so `INSERT INTO t SELECT * FROM t`
/// does not see its own rows.
pub(crate) fn run_insert(pager: &mut Pager, insert: &Insert) -> Result<Option<QueryResult>> {
    run_insert_in(pager, insert, &[])
}

/// Run an `INSERT` while the triggers named in `running` run: they do not
/// fire again.
pub(crate) fn run_insert_in(
    pager: &mut Pager,
    insert: &Insert,
    running: &[String],
) -> Result<Option<QueryResult>> {
    let entries = read_schema(pager)?;
    if let Some(view) = find_view(&entries, &insert.table) {
        return insert_view(pager, &entries, view, insert, running);
    }
    let table = Table::find(&entries, &insert.table)?;
    table.check_writable()?;
    let targets = targets(&table, insert)?;
    let clauses = upsert_clauses(&table, &insert.upserts)?;
    // A bad `RETURNING` list fails before the first row is written.
    if let Some(items) = &insert.returning {
        returning_rows(&table, items, &[])?;
    }
    // The rowid key can have a conflict only when the statement gives the
    // rowid, also as NULL.
    let rowid_given = targets.iter().any(|target| match target {
        Target::Rowid => true,
        Target::Column(index) => table.rowid_alias == Some(*index),
    });
    let triggers = update_triggers(&entries, &table, insert, &clauses, rowid_given, running)?;
    let upsert = Upserts {
        clauses: &clauses,
        triggers: &triggers,
        running,
    };
    let change = Change::Insert;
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
    let rows = source_rows(pager, &table, insert, targets.len())?;
    let mut written = Vec::new();
    for row in rows {
        let (rowid, values) = new_values(&table, &targets, row)?;
        if !before.is_empty() {
            // A rowid that the statement does not give is -1 in NEW, as in SQLite.
            let new_rowid = rowid.unwrap_or(-1);
            let mut new = values.clone();
            if let Some(alias) = table.rowid_alias {
                new[alias] = Value::Integer(new_rowid);
            }
            let new = Some((new_rowid, new.as_slice()));
            if !fire_triggers(pager, &table, &before, None, new, insert.conflict, running)? {
                // `RAISE(IGNORE)`: the row is not written.
                continue;
            }
        }
        match insert_values(pager, &table, insert.conflict, rowid, values, &upsert)? {
            Written::Row(rowid, values) => {
                if !after.is_empty() {
                    let new = Some((rowid, values.as_slice()));
                    // After `RAISE(IGNORE)` the row stays written.
                    fire_triggers(pager, &table, &after, None, new, insert.conflict, running)?;
                }
                written.push((rowid, values));
            }
            // `DO UPDATE` changed a row: it is in `RETURNING`, its `UPDATE`
            // triggers ran, and no `INSERT` trigger runs after it.
            Written::Updated(rowid, values) => written.push((rowid, values)),
            Written::Skipped => {}
        }
    }
    match &insert.returning {
        Some(items) => Ok(Some(returning_rows(&table, items, &written)?)),
        None => Ok(None),
    }
}

/// The rows of the source of `insert`, each with one value for each of
/// its `targets` targets. A `SELECT` is read to its end first.
pub(super) fn source_rows(
    pager: &mut Pager,
    table: &Table,
    insert: &Insert,
    targets: usize,
) -> Result<Vec<Vec<Value>>> {
    Ok(match &insert.source {
        InsertSource::Values(lists) => {
            let count = lists.first().map_or(0, Vec::len);
            if lists.iter().any(|exprs| exprs.len() != count) {
                let message = "all VALUES must have the same number of terms";
                return Err(Error::Sql(message.to_string()));
            }
            check_counts(table, insert, count, targets)?;
            let no_row = Row {
                rowids: &[],
                values: &[],
                inner: None,
            };
            let mut rows = Vec::with_capacity(lists.len());
            for exprs in lists {
                let mut row = Vec::with_capacity(count);
                for expr in exprs {
                    row.push(eval(&bind(expr, &[])?, &no_row)?);
                }
                rows.push(row);
            }
            rows
        }
        InsertSource::Select(select) => {
            let result = run_select(pager, select)?;
            check_counts(table, insert, result.columns.len(), targets)?;
            result.rows
        }
    })
}

/// The `UPDATE` triggers of one `ON CONFLICT` clause: the BEFORE triggers,
/// then the AFTER triggers. A `DO NOTHING` clause has none.
type UpdateTriggers = (Vec<RowTrigger>, Vec<RowTrigger>);

/// The `ON CONFLICT` clauses of a statement, with the `UPDATE` triggers of
/// each clause and the names of the triggers that run already.
struct Upserts<'a> {
    clauses: &'a [UpsertClause],
    triggers: &'a [UpdateTriggers],
    running: &'a [String],
}

/// The `UPDATE` triggers that each `ON CONFLICT` clause of `insert` fires for
/// a row that it changes. `UPDATE OF <columns>` looks at the `SET` list of
/// its own clause. As in SQLite, the names of NEW and OLD are checked here,
/// before the first row, for each clause of `clauses` that can take a row,
/// also when it then takes none. A clause cannot take a row when no key is
/// left for it: the rowid has a conflict only when the statement gives the
/// rowid (`rowid_given`), and an earlier clause with the same target takes
/// the rows of that target. A target names one index: a second `UNIQUE`
/// index with the same columns goes to a clause without a target.
fn update_triggers(
    entries: &[crate::schema::SchemaEntry],
    table: &Table,
    insert: &Insert,
    clauses: &[UpsertClause],
    rowid_given: bool,
    running: &[String],
) -> Result<Vec<UpdateTriggers>> {
    let change = Change::Update;
    // The keys that can have a conflict and that no earlier clause names.
    let unique = table.indexes.iter().filter(|index| index.unique);
    let mut free: Vec<Option<Vec<usize>>> =
        unique.map(|index| Some(index.columns.clone())).collect();
    if rowid_given {
        free.push(None);
    }
    // The targets of the earlier clauses.
    let mut named: Vec<&Option<Vec<usize>>> = Vec::new();
    let mut all = Vec::with_capacity(insert.upserts.len());
    for (upsert, clause) in insert.upserts.iter().zip(clauses) {
        let can_take = match &clause.key {
            UpsertKey::Any => !free.is_empty(),
            UpsertKey::Key(key) if named.contains(&key) => false,
            UpsertKey::Key(key) => {
                named.push(key);
                let index = free.iter().position(|other| other == key);
                index.map(|index| free.remove(index)).is_some()
            }
        };
        let (UpsertAction::Update { assignments, .. }, true) = (&upsert.action, can_take) else {
            all.push((Vec::new(), Vec::new()));
            continue;
        };
        let set: Vec<String> = assignments.iter().map(|(name, _)| name.clone()).collect();
        let name = &table.name;
        let before = row_triggers(entries, name, TriggerTime::Before, change, &set, running)?;
        let after = row_triggers(entries, name, TriggerTime::After, change, &set, running)?;
        check_triggers(table, &before, change)?;
        check_triggers(table, &after, change)?;
        all.push((before, after));
    }
    Ok(all)
}

/// What `insert_values` did with a row.
#[derive(Debug, PartialEq)]
enum Written {
    /// The row is in the table: its rowid and its stored values.
    Row(i64, Vec<Value>),
    /// `DO UPDATE` changed the row of a conflict: its rowid and its new values.
    Updated(i64, Vec<Value>),
    /// The row was skipped (`OR IGNORE`).
    Skipped,
}

/// Record what the failing statement keeps for a constraint error with the
/// conflict action `conflict`, and return the error. Only `FAIL` and
/// `ROLLBACK` change what is kept; the other actions undo the statement.
pub(super) fn fail(pager: &mut Pager, conflict: ConflictAction, error: Error) -> Error {
    match conflict {
        ConflictAction::Fail => pager.set_on_error(OnError::Keep),
        ConflictAction::Rollback => pager.set_on_error(OnError::Rollback),
        _ => {}
    }
    error
}

/// Whether the table has the row `rowid`, and its values when it has.
/// The values have the rowid in the place of the rowid alias column.
pub(super) fn stored_row(
    pager: &mut Pager,
    table: &Table,
    rowid: i64,
) -> Result<Option<Vec<Value>>> {
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(table.root_page);
    while let Some((found, payload)) = cursor.next_row(pager)? {
        if found == rowid {
            let record = decode_record(&payload, encoding)?;
            return table.row(rowid, record).map(Some);
        }
        if found > rowid {
            break;
        }
    }
    Ok(None)
}

/// One conflict of a new row: the rowid of the other row, the columns of the
/// key (`None` for the rowid) and the `ON CONFLICT` action of that key.
pub(super) type Conflict = (i64, Option<Vec<usize>>, Option<ConflictAction>);

/// The rows that a new row of `rowid` and values `row` conflicts with: the
/// row of the same rowid, when there is one (`None` for its columns), then
/// the rows that share a value of a `UNIQUE` index (with the index columns).
/// Each conflict carries the `ON CONFLICT` action of its own key. A row that
/// conflicts in two indexes is listed once for each index, since each index
/// has its own action. `except` is the rowid of a row that is
/// changed: that row is never a conflict of itself.
pub(super) fn conflicts(
    pager: &mut Pager,
    table: &Table,
    rowid: i64,
    row: &[Value],
    except: Option<i64>,
) -> Result<Vec<Conflict>> {
    let mut found = Vec::new();
    if except != Some(rowid) && stored_row(pager, table, rowid)?.is_some() {
        found.push((rowid, None, table.conflict_of(None)));
    }
    for (other, columns, action) in find_unique_conflicts(pager, table, row, except)? {
        found.push((other, Some(columns), action));
    }
    Ok(found)
}

/// Delete the rows `rowids` with their index keys, for `OR REPLACE`.
/// `sqlite_sequence` keeps its value, as with a plain `DELETE`.
pub(super) fn delete_conflicting(pager: &mut Pager, table: &Table, rowids: &[i64]) -> Result<()> {
    for rowid in rowids {
        if let Some(values) = stored_row(pager, table, *rowid)? {
            delete_keys(pager, table, &values, *rowid)?;
            delete_row(pager, table.root_page, *rowid)?;
        }
    }
    Ok(())
}

/// The action for a violated constraint: the `OR` clause of the statement,
/// else the `ON CONFLICT` clause of the constraint, else `ABORT`.
pub(super) fn action_for(
    statement: Option<ConflictAction>,
    constraint: Option<ConflictAction>,
) -> ConflictAction {
    statement.or(constraint).unwrap_or(ConflictAction::Abort)
}

/// Decide what a new row does when it conflicts with the rows `found`. Each
/// conflict has its own action. The first action that is not `REPLACE`
/// decides, in the order of `found` (SQLite's order of the checks: the rowid,
/// then the index made last first); the rows of the `REPLACE` conflicts are
/// deleted only when none of them stops the row. Returns `false` when the row
/// is skipped.
pub(super) fn resolve_conflicts(
    pager: &mut Pager,
    table: &Table,
    statement: Option<ConflictAction>,
    found: &[Conflict],
) -> Result<bool> {
    let mut replaced = Vec::new();
    for (rowid, columns, constraint) in found {
        let action = action_for(statement, *constraint);
        match action {
            ConflictAction::Replace => replaced.push(*rowid),
            ConflictAction::Ignore => return Ok(false),
            _ => {
                let error = match columns {
                    None => unique_error(table),
                    Some(columns) => unique_failed(table, columns),
                };
                return Err(fail(pager, action, error));
            }
        }
    }
    delete_conflicting(pager, table, &replaced)?;
    Ok(true)
}

/// The new row of `row` (one value for each target, in order) before the
/// checks: each given value with the affinity of its column, the default for
/// each other column, and the rowid that the row gives (`None` for no rowid
/// or NULL). A rowid that is not an integer is `datatype mismatch`.
fn new_values(
    table: &Table,
    targets: &[Target],
    row: Vec<Value>,
) -> Result<(Option<i64>, Vec<Value>)> {
    let mut values: Vec<Option<Value>> = vec![None; table.columns.len()];
    let mut rowid = None;
    for (target, value) in targets.iter().zip(row) {
        match target {
            Target::Column(index) if table.rowid_alias == Some(*index) => rowid = Some(value),
            Target::Column(index) => values[*index] = Some(value),
            Target::Rowid => rowid = Some(value),
        }
    }
    let mut record = Vec::with_capacity(values.len());
    for (value, column) in values.into_iter().zip(&table.columns) {
        record.push(match value {
            Some(value) => apply_affinity(value, column.affinity),
            None => column.default_value()?,
        });
    }
    let rowid = explicit_rowid(rowid.unwrap_or(Value::Null))?;
    Ok((rowid, record))
}

/// Write one new row from `new_values`. With the `OR` clause `conflict` of
/// the statement (or none), a conflicting row is replaced, skipped or
/// reported as an error; the checks all run before the first write. A
/// conflict on the key of a clause of `upsert` (the `ON CONFLICT` clauses)
/// skips the row (`DO NOTHING`) or changes the row of the conflict
/// (`DO UPDATE`).
fn insert_values(
    pager: &mut Pager,
    table: &Table,
    conflict: Option<ConflictAction>,
    rowid: Option<i64>,
    values: Vec<Value>,
    upsert: &Upserts,
) -> Result<Written> {
    let seq_before = if table.autoincrement {
        sequence(pager, &table.name)?
    } else {
        0
    };
    let rowid = match rowid {
        Some(rowid) => rowid,
        None if table.autoincrement => {
            let largest = max_rowid(pager, table.root_page)?
                .unwrap_or(0)
                .max(seq_before);
            if largest == i64::MAX {
                return Err(Error::Sql("database or disk is full".into()));
            }
            largest + 1
        }
        None => match max_rowid(pager, table.root_page)? {
            None => 1,
            Some(i64::MAX) => {
                return Err(Error::Unsupported(
                    "a new rowid after the largest rowid".into(),
                ))
            }
            Some(max) => max + 1,
        },
    };
    // As in SQLite, a row that got a rowid moves the sequence, also when
    // an `ON CONFLICT` clause or `OR IGNORE` skips it. The sequence moves
    // before the row is placed: an `UPDATE` trigger of `DO UPDATE` that
    // inserts into this table gets the rowids after this one.
    // A row that fails gives the sequence back: with `FAIL` the changes of
    // the statement stay, and the row did not get its rowid.
    if !(table.autoincrement && rowid > seq_before) {
        return place_row(pager, table, conflict, rowid, values, upsert);
    }
    let kept = sequence_value(pager, &table.name)?;
    set_sequence(pager, &table.name, rowid)?;
    let written = place_row(pager, table, conflict, rowid, values, upsert);
    if written.is_err() {
        match kept {
            Some(seq) => write_sequence(pager, &table.name, seq)?,
            None => delete_sequence(pager, &table.name)?,
        }
    }
    written
}

/// Check the new row `record` of rowid `rowid` and write it, or let an
/// `ON CONFLICT` clause of `upsert` take it.
fn place_row(
    pager: &mut Pager,
    table: &Table,
    conflict: Option<ConflictAction>,
    rowid: i64,
    mut record: Vec<Value>,
    upsert: &Upserts,
) -> Result<Written> {
    for (index, column) in table.columns.iter().enumerate() {
        let is_alias = table.rowid_alias == Some(index);
        if record[index] == Value::Null && column.not_null && !is_alias {
            let action = action_for(conflict, column.not_null_conflict);
            match action {
                ConflictAction::Ignore => return Ok(Written::Skipped),
                ConflictAction::Replace => record[index] = column.default_value()?,
                _ => {}
            }
            if record[index] == Value::Null {
                let message = format!("NOT NULL constraint failed: {}.{}", table.name, column.name);
                return Err(fail(pager, action, Error::Sql(message)));
            }
        }
    }
    // The alias column holds the rowid in the row that the checks and the keys see.
    let mut row = record.clone();
    if let Some(alias) = table.rowid_alias {
        row[alias] = Value::Integer(rowid);
    }
    if let Err(error) = check_constraints(table, rowid, &row) {
        // A CHECK has no action of its own: its action is the OR clause or ABORT.
        if conflict == Some(ConflictAction::Ignore) {
            return Ok(Written::Skipped);
        }
        let action = conflict.unwrap_or(ConflictAction::Abort);
        return Err(fail(pager, action, error));
    }
    let found = conflicts(pager, table, rowid, &row, None)?;
    // An `ON CONFLICT` clause takes the row before `REPLACE` deletes any
    // other row.
    if let Some((index, target)) = choose(upsert.clauses, &found) {
        return match &upsert.clauses[index].action {
            Action::Nothing => Ok(Written::Skipped),
            Action::Update { sets, where_clause } => {
                let update = DoUpdate {
                    sets,
                    where_clause: where_clause.as_ref(),
                    triggers: &upsert.triggers[index],
                    running: upsert.running,
                };
                update_row(pager, table, target, (rowid, &row), &update)
            }
        };
    }
    if !resolve_conflicts(pager, table, conflict, &found)? {
        return Ok(Written::Skipped);
    }
    // The rowid is free now, so the write cannot find it in the table.
    let written = insert_row(pager, table.root_page, rowid, &encode_record(&record))?;
    debug_assert!(written, "the conflicts above checked the rowid");
    if !table.indexes.is_empty() {
        insert_keys(pager, table, &row, rowid)?;
    }
    let mut stored = record;
    if let Some(alias) = table.rowid_alias {
        stored[alias] = Value::Integer(rowid);
    }
    Ok(Written::Row(rowid, stored))
}

/// One `DO UPDATE` clause that takes a row: its `SET` list, its `WHERE`, its
/// `UPDATE` triggers and the names of the triggers that run already.
struct DoUpdate<'a> {
    sets: &'a [(Option<usize>, Bound)],
    where_clause: Option<&'a Bound>,
    triggers: &'a UpdateTriggers,
    running: &'a [String],
}

/// `DO UPDATE` on the row `target` for the new row `excluded` (its rowid and
/// its values): the `SET` list of `update` when its `WHERE` is true. The
/// `UPDATE` triggers of the clause fire as for an `UPDATE`. Each error is
/// ABORT, whatever the `OR` clause and the `ON CONFLICT` of the columns, and
/// ABORT is also the `OR` clause of each statement of the trigger bodies.
fn update_row(
    pager: &mut Pager,
    table: &Table,
    target: i64,
    excluded: (i64, &[Value]),
    update: &DoUpdate,
) -> Result<Written> {
    let sets = update.sets;
    // The conflict proves that the row is there.
    let old = stored_row(pager, table, target)?.unwrap_or_default();
    let values: Vec<Value> = old.iter().chain(excluded.1).cloned().collect();
    let rowids = [Some(target), Some(excluded.0)];
    let row = Row {
        rowids: &rowids,
        values: &values,
        inner: None,
    };
    if let Some(filter) = update.where_clause {
        if !holds(filter, &row)? {
            return Ok(Written::Skipped);
        }
    }
    let mut new = old.clone();
    let mut new_rowid = Value::Integer(target);
    for (column, expr) in sets {
        match column {
            Some(index) => {
                new[*index] = apply_affinity(eval(expr, &row)?, table.columns[*index].affinity)
            }
            None => new_rowid = apply_affinity(eval(expr, &row)?, Affinity::Integer),
        }
    }
    let Value::Integer(new_rowid) = new_rowid else {
        return Err(Error::Sql("datatype mismatch".to_string()));
    };
    let assigned: Vec<usize> = sets.iter().filter_map(|(column, _)| *column).collect();
    let abort = Some(ConflictAction::Abort);
    let (before, after) = update.triggers;
    // A BEFORE trigger may change or delete the row: the keys to delete are
    // the keys of the row that is in the table now.
    let mut stored = None;
    if !before.is_empty() {
        let mut new_row = new.clone();
        if let Some(alias) = table.rowid_alias {
            new_row[alias] = Value::Integer(new_rowid);
        }
        let old_row = Some((target, old.as_slice()));
        let new_row = Some((new_rowid, new_row.as_slice()));
        if !fire_triggers(
            pager,
            table,
            before,
            old_row,
            new_row,
            abort,
            update.running,
        )? {
            // `RAISE(IGNORE)`: the row keeps its values.
            return Ok(Written::Skipped);
        }
        let Some(current) = stored_row(pager, table, target)? else {
            return Ok(Written::Skipped);
        };
        // A column that SET does not name takes the value that is there now.
        for (index, value) in current.iter().enumerate() {
            if !assigned.contains(&index) && table.rowid_alias != Some(index) {
                new[index] = value.clone();
            }
        }
        stored = Some(current);
    }
    let stored = stored.as_deref().unwrap_or(&old);
    let new = (new_rowid, new);
    // With ABORT, `replace_row` writes the row or gives an error.
    let written = replace_row(pager, table, target, stored, new, &assigned, abort)?;
    if let (Some(row), false) = (&written, after.is_empty()) {
        // OLD is the row from before the BEFORE triggers, as in SQLite.
        let old_row = Some((target, old.as_slice()));
        let new_row = Some((new_rowid, row.as_slice()));
        // After `RAISE(IGNORE)` the row stays changed.
        fire_triggers(pager, table, after, old_row, new_row, abort, update.running)?;
    }
    Ok(written.map_or(Written::Skipped, |row| Written::Updated(new_rowid, row)))
}

/// The root page of `sqlite_sequence`, and its rows: (rowid, values).
type SequenceRows = (u32, Vec<(i64, Vec<Value>)>);

/// The rows of `sqlite_sequence`, and the root page of the table.
fn sequence_rows(pager: &mut Pager) -> Result<SequenceRows> {
    let table = Table::find(&read_schema(pager)?, "sqlite_sequence")?;
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(table.root_page);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        rows.push((rowid, table.row(rowid, decode_record(&payload, encoding)?)?));
    }
    Ok((table.root_page, rows))
}

/// The `seq` of a row of `sqlite_sequence`. A value that is not an integer is 0.
fn seq_of(values: &[Value]) -> i64 {
    match values[1] {
        Value::Integer(seq) => seq,
        _ => 0,
    }
}

/// The `seq` of the table `name`; 0 when `sqlite_sequence` has no row for it.
fn sequence(pager: &mut Pager, name: &str) -> Result<i64> {
    let (_, rows) = sequence_rows(pager)?;
    let key = Value::Text(name.to_string());
    Ok(rows
        .iter()
        .find(|(_, values)| values[0] == key)
        .map_or(0, |(_, values)| seq_of(values)))
}

/// The stored `seq` of the table `name`; `None` when `sqlite_sequence` has
/// no row for it.
fn sequence_value(pager: &mut Pager, name: &str) -> Result<Option<Value>> {
    let (_, rows) = sequence_rows(pager)?;
    let key = Value::Text(name.to_string());
    let row = rows.into_iter().find(|(_, values)| values[0] == key);
    Ok(row.map(|(_, mut values)| values.swap_remove(1)))
}

/// Whether the database has the table `sqlite_sequence`.
fn has_sequence_table(pager: &mut Pager) -> Result<bool> {
    Ok(read_schema(pager)?
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence")))
}

/// Delete the row of the table `name` in `sqlite_sequence`, as `DROP TABLE`
/// does. Nothing happens when the database has no `sqlite_sequence`.
pub(crate) fn delete_sequence(pager: &mut Pager, name: &str) -> Result<()> {
    if !has_sequence_table(pager)? {
        return Ok(());
    }
    let (root, rows) = sequence_rows(pager)?;
    let key = Value::Text(name.to_string());
    for (rowid, values) in rows {
        if values[0] == key {
            delete_row(pager, root, rowid)?;
        }
    }
    Ok(())
}

/// Give the rows of `sqlite_sequence` that name the table `old` the name
/// `new`, as `ALTER TABLE ... RENAME TO` does. The rowid and the `seq` stay.
/// Nothing happens when the database has no `sqlite_sequence`.
pub(crate) fn rename_sequence(pager: &mut Pager, old: &str, new: &str) -> Result<()> {
    if !has_sequence_table(pager)? {
        return Ok(());
    }
    let (root, rows) = sequence_rows(pager)?;
    let key = Value::Text(old.to_string());
    for (rowid, values) in rows {
        if values[0] == key {
            let record = encode_record(&[Value::Text(new.to_string()), values[1].clone()]);
            delete_row(pager, root, rowid)?;
            insert_row(pager, root, rowid, &record)?;
        }
    }
    Ok(())
}

/// Set the `seq` of the table `name`: replace its row, or add one.
fn set_sequence(pager: &mut Pager, name: &str, seq: i64) -> Result<()> {
    write_sequence(pager, name, Value::Integer(seq))
}

/// Store `seq` as the `seq` of the table `name`: replace its row, or add one.
fn write_sequence(pager: &mut Pager, name: &str, seq: Value) -> Result<()> {
    let (root, rows) = sequence_rows(pager)?;
    let key = Value::Text(name.to_string());
    let record = encode_record(&[key.clone(), seq]);
    match rows.iter().find(|(_, values)| values[0] == key) {
        Some((rowid, _)) => {
            delete_row(pager, root, *rowid)?;
            insert_row(pager, root, *rowid, &record)?;
        }
        None => {
            let rowid = max_rowid(pager, root)?.map_or(1, |max| max + 1);
            insert_row(pager, root, rowid, &record)?;
        }
    }
    Ok(())
}
