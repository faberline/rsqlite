//! `INSERT`: new rows in one table.

use super::compare::{apply_affinity, truth};
use super::expr::{bind, eval, Row, ROWID_NAMES};
use super::keys::insert_keys;
use super::table::Table;
use crate::btree::{delete_row, insert_row, max_rowid, TableCursor};
use crate::error::{Error, Result};
use crate::format::{decode_record, encode_record};
use crate::schema::read_schema;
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
        let seq_before = if table.autoincrement {
            sequence(pager, &table.name)?
        } else {
            0
        };
        let rowid = match explicit_rowid(rowid.unwrap_or(Value::Null))? {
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

/// The root page of `sqlite_sequence`, and its rows: (rowid, table name, seq).
type SequenceRows = (u32, Vec<(i64, String, i64)>);

/// The rows of `sqlite_sequence` as (rowid, table name, seq), and the root
/// page of the table. A name that is not text is empty, and a `seq` that is
/// not an integer is 0.
fn sequence_rows(pager: &mut Pager) -> Result<SequenceRows> {
    let table = Table::find(&read_schema(pager)?, "sqlite_sequence")
        .map_err(|_| Error::Corrupt("the table sqlite_sequence is missing".into()))?;
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(table.root_page);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let values = table.row(rowid, decode_record(&payload, encoding)?)?;
        let name = match &values[0] {
            Value::Text(name) => name.clone(),
            _ => String::new(),
        };
        let seq = match values[1] {
            Value::Integer(seq) => seq,
            _ => 0,
        };
        rows.push((rowid, name, seq));
    }
    Ok((table.root_page, rows))
}

/// The `seq` of the table `name`; 0 when `sqlite_sequence` has no row for it.
fn sequence(pager: &mut Pager, name: &str) -> Result<i64> {
    let (_, rows) = sequence_rows(pager)?;
    Ok(rows
        .iter()
        .find(|(_, row_name, _)| row_name == name)
        .map_or(0, |(_, _, seq)| *seq))
}

/// Set the `seq` of the table `name`: replace its row, or add one.
fn set_sequence(pager: &mut Pager, name: &str, seq: i64) -> Result<()> {
    let (root, rows) = sequence_rows(pager)?;
    let record = encode_record(&[Value::Text(name.to_string()), Value::Integer(seq)]);
    match rows.iter().find(|(_, row_name, _)| row_name == name) {
        Some((rowid, _, _)) => {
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
