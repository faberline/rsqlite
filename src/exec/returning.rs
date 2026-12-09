//! `RETURNING`: the rows that a change gives back. Each row has one value
//! for each item of the list, as a `SELECT` of the changed table gives them.

use super::expr::{eval, Row};
use super::select::{result_columns, QueryResult};
use super::table::Table;
use crate::error::Result;
use crate::sql::{ResultColumn, Select};
use crate::value::Value;

/// The rows of a `RETURNING` list for the changed rows. Each changed row is
/// its rowid and its stored values. With no changed row, the list is only
/// checked: its names come back, and a bad item is an error.
pub(super) fn returning_rows(
    table: &Table,
    items: &[ResultColumn],
    rows: &[(i64, Vec<Value>)],
) -> Result<QueryResult> {
    let select = Select {
        columns: items.to_vec(),
        ..Select::default()
    };
    let (columns, bound) = result_columns(&select, std::slice::from_ref(table), &mut None)?;
    let mut out = Vec::with_capacity(rows.len());
    for (rowid, values) in rows {
        let row = Row {
            rowids: &[Some(*rowid)],
            values,
            inner: None,
        };
        let mut result = Vec::with_capacity(bound.len());
        for expr in &bound {
            result.push(eval(expr, &row)?);
        }
        out.push(result);
    }
    Ok(QueryResult { columns, rows: out })
}
