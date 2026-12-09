//! The rows of a `RETURNING` list. The list is read like the list of a
//! `SELECT` over the table, and each written row gives one result row.

use super::expr::{eval, Row};
use super::select::{result_columns, QueryResult};
use super::table::Table;
use crate::error::Result;
use crate::sql::{ResultColumn, Select};
use crate::value::Value;

/// The rows of the `RETURNING` list `items` for the written rows `rows`.
/// Each written row has its rowid and its stored values, with the rowid in
/// the place of the rowid alias column. With no rows the list is only checked.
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
        let rowids = [Some(*rowid)];
        let row = Row {
            rowids: &rowids,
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
