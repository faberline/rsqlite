//! `INSERT`: new rows in one table.

use super::compare::{apply_affinity, truth};
use super::expr::{bind, eval, Row, ROWID_NAMES};
use super::keys::insert_keys;
use super::table::Table;
use crate::btree::{delete_row, insert_row, max_rowid, TableCursor};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::{read_schema, ObjectKind};
use crate::sql::{Affinity, Insert};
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

/// The number of values in each row must agree with the targets.
fn check_counts(table: &Table, insert: &Insert, targets: usize) -> Result<()> {
    let count = insert.rows[0].len();
    if insert.rows.iter().any(|row| row.len() != count) {
        let message = "all VALUES must have the same number of terms";
        return Err(Error::Sql(message.to_string()));
    }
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

/// Run an `INSERT`.
pub(crate) fn run_insert(pager: &mut Pager, insert: &Insert) -> Result<()> {
    let table = Table::find_for_change(&read_schema(pager)?, &insert.table)?;
    table.check_writable()?;
    let targets = targets(&table, insert)?;
    check_counts(&table, insert, targets.len())?;
    let no_row = Row {
        rowids: &[],
        values: &[],
    };
    for exprs in &insert.rows {
        let mut values: Vec<Option<Value>> = vec![None; table.columns.len()];
        let mut rowid = None;
        for (target, expr) in targets.iter().zip(exprs) {
            let value = eval(&bind(expr, &[])?, &no_row)?;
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
        // The `seq` of an AUTOINCREMENT table is read before the row, also when the rowid is explicit.
        let seq_before = match table.autoincrement {
            true => sequence(pager, &table.name)?,
            false => 0,
        };
        let rowid = match explicit_rowid(rowid.unwrap_or(Value::Null))? {
            Some(rowid) => rowid,
            None if table.autoincrement => {
                let max = max_rowid(pager, table.root_page)?
                    .map_or(seq_before, |max| max.max(seq_before));
                if max == i64::MAX {
                    return Err(Error::Sql("database or disk is full".into()));
                }
                max + 1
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
        // The alias column holds the rowid in the row that the checks and the keys see.
        let mut row = record.clone();
        if let Some(alias) = table.rowid_alias {
            row[alias] = Value::Integer(rowid);
        }
        check_constraints(&table, rowid, &row)?;
        if !insert_row(pager, table.root_page, rowid, &encode_record(&record))? {
            return Err(unique_error(&table));
        }
        if !table.indexes.is_empty() {
            insert_keys(pager, &table, &row, rowid)?;
        }
        if table.autoincrement && rowid > seq_before {
            set_sequence(pager, &table.name, rowid)?;
        }
    }
    Ok(())
}

/// The table `sqlite_sequence`, which keeps the last rowid of each
/// AUTOINCREMENT table.
fn sequence_table(pager: &mut Pager) -> Result<Table> {
    let entries = read_schema(pager)?;
    let found = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence"));
    if !found {
        return Err(Error::Corrupt(
            "the table sqlite_sequence is missing".into(),
        ));
    }
    Table::find(&entries, "sqlite_sequence")
}

/// The row of the table `name` in `sqlite_sequence`: its rowid and its
/// `seq`. A `seq` that is not an integer counts as 0.
fn sequence_row(pager: &mut Pager, root: u32, name: &str) -> Result<Option<(i64, i64)>> {
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(root);
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let values = decode_record(&payload, encoding)?;
        if matches!(values.first(), Some(Value::Text(text)) if text.as_str() == name) {
            let seq = match values.get(1) {
                Some(Value::Integer(seq)) => *seq,
                _ => 0,
            };
            return Ok(Some((rowid, seq)));
        }
    }
    Ok(None)
}

/// The `seq` of the table `name`: 0 when `sqlite_sequence` has no row for it.
fn sequence(pager: &mut Pager, name: &str) -> Result<i64> {
    let root = sequence_table(pager)?.root_page;
    Ok(sequence_row(pager, root, name)?.map_or(0, |(_, seq)| seq))
}

/// Set the `seq` of the table `name` in `sqlite_sequence`, and add its row
/// when it has none.
fn set_sequence(pager: &mut Pager, name: &str, seq: i64) -> Result<()> {
    let root = sequence_table(pager)?.root_page;
    let payload = encode_record(&[Value::Text(name.to_string()), Value::Integer(seq)]);
    match sequence_row(pager, root, name)? {
        Some((rowid, _)) => {
            delete_row(pager, root, rowid)?;
            insert_row(pager, root, rowid, &payload)?;
        }
        None => {
            let rowid = max_rowid(pager, root)?.map_or(1, |max| max + 1);
            insert_row(pager, root, rowid, &payload)?;
        }
    }
    Ok(())
}
