//! `INSERT`: new rows in one table.

use super::compare::{apply_affinity, truth};
use super::expr::{bind, eval, Row, ROWID_NAMES};
use super::keys::insert_keys;
use super::select::run_select;
use super::table::Table;
use crate::btree::{insert_row, max_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::read_schema;
use crate::sql::{Affinity, Insert, InsertSource};
use crate::storage::Pager;
use crate::value::Value;

/// The place that one value of a row goes to.
#[derive(Clone, Copy)]
enum Target {
    Column(usize),
    Rowid,
}

/// The targets of the values of a row, from the column list of the INSERT.
fn targets(table: &Table, insert: &Insert) -> Result<Vec<Target>> {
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
pub(crate) fn run_insert(pager: &mut Pager, insert: &Insert) -> Result<()> {
    let table = Table::find_for_change(&read_schema(pager)?, &insert.table)?;
    table.check_writable()?;
    let targets = targets(&table, insert)?;
    let rows = match &insert.source {
        InsertSource::Values(lists) => {
            let count = lists.first().map_or(0, Vec::len);
            if lists.iter().any(|exprs| exprs.len() != count) {
                let message = "all VALUES must have the same number of terms";
                return Err(Error::Sql(message.to_string()));
            }
            check_counts(&table, insert, count, targets.len())?;
            let no_row = Row {
                rowids: &[],
                values: &[],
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
            check_counts(&table, insert, result.columns.len(), targets.len())?;
            result.rows
        }
    };
    for row in rows {
        insert_values(pager, &table, &targets, row)?;
    }
    Ok(())
}

/// Write one row. `row` has one value for each target, in order.
fn insert_values(
    pager: &mut Pager,
    table: &Table,
    targets: &[Target],
    row: Vec<Value>,
) -> Result<()> {
    let mut values: Vec<Option<Value>> = vec![None; table.columns.len()];
    let mut rowid = None;
    for (target, value) in targets.iter().zip(row) {
        match target {
            Target::Column(index) if table.rowid_alias == Some(*index) => rowid = Some(value),
            Target::Column(index) => values[*index] = Some(value),
            Target::Rowid => rowid = Some(value),
        }
    }
    let mut record = Vec::new();
    for (value, column) in values.into_iter().zip(&table.columns) {
        let value = match value {
            Some(value) => apply_affinity(value, column.affinity),
            None => column.default_value()?,
        };
        let is_alias = table.rowid_alias == Some(record.len());
        if value == Value::Null && column.not_null && !is_alias {
            let message = format!("NOT NULL constraint failed: {}.{}", table.name, column.name);
            return Err(Error::Sql(message));
        }
        record.push(value);
    }
    let rowid = match explicit_rowid(rowid.unwrap_or(Value::Null))? {
        Some(rowid) => rowid,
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
    // The alias column holds the rowid in the row that the checks and the keys see.
    let mut row = record.clone();
    if let Some(alias) = table.rowid_alias {
        row[alias] = Value::Integer(rowid);
    }
    check_constraints(table, rowid, &row)?;
    if !insert_row(pager, table.root_page, rowid, &encode_record(&record))? {
        return Err(unique_error(table));
    }
    if !table.indexes.is_empty() {
        insert_keys(pager, table, &row, rowid)?;
    }
    Ok(())
}
