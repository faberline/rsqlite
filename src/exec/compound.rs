//! A compound `SELECT`. Its parts are combined from left to right, and then
//! the `ORDER BY` and the `LIMIT` of the whole result apply.

use super::compare::compare_values;
use super::select::QueryResult;
use super::select::{ordinal, run_select, same_row};
use crate::error::{Error, Result};
use crate::sql::{Compound, Expr, OrderTerm, SetOp};
use crate::storage::Pager;
use crate::value::Value;
use std::cmp::Ordering;

/// Run a compound `SELECT`. The column names are those of the first part.
pub(crate) fn run_compound(pager: &mut Pager, compound: &Compound) -> Result<QueryResult> {
    let first = run_select(pager, &compound.first)?;
    let columns = first.columns;
    let mut rows = first.rows;
    for (op, select) in &compound.rest {
        let right = run_select(pager, select)?;
        if right.columns.len() != columns.len() {
            return Err(Error::Sql(format!(
                "SELECTs to the left and right of {} do not have the same number of result columns",
                op.name()
            )));
        }
        rows = combine(*op, rows, right.rows);
    }
    sort_rows(&columns, &mut rows, &compound.order_by)?;
    let offset = usize::try_from(compound.offset).unwrap_or(0);
    let limit = compound
        .limit
        .and_then(|limit| usize::try_from(limit).ok())
        .unwrap_or(usize::MAX);
    let rows = rows.into_iter().skip(offset).take(limit).collect();
    Ok(QueryResult { columns, rows })
}

/// The rows of `op` on the rows of `left` and `right`. Two rows are equal
/// when each of their values is equal, and NULL equals NULL.
fn combine(op: SetOp, left: Vec<Vec<Value>>, right: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    match op {
        SetOp::UnionAll => left.into_iter().chain(right).collect(),
        SetOp::Union => distinct(left.into_iter().chain(right)),
        SetOp::Intersect => distinct(
            left.into_iter()
                .filter(|row| right.iter().any(|other| same_row(row, other))),
        ),
        SetOp::Except => distinct(
            left.into_iter()
                .filter(|row| !right.iter().any(|other| same_row(row, other))),
        ),
    }
}

/// Each row once: the first row of each class of equal rows, in order.
fn distinct(rows: impl Iterator<Item = Vec<Value>>) -> Vec<Vec<Value>> {
    let mut kept: Vec<Vec<Value>> = Vec::new();
    for row in rows {
        if !kept.iter().any(|other| same_row(other, &row)) {
            kept.push(row);
        }
    }
    kept
}

/// Sort the rows by the terms of `ORDER BY`. A term is the position of a
/// result column or the name of one. The sort is stable.
fn sort_rows(columns: &[String], rows: &mut [Vec<Value>], terms: &[OrderTerm]) -> Result<()> {
    let mut keys = Vec::with_capacity(terms.len());
    for (position, term) in terms.iter().enumerate() {
        keys.push((column_of(columns, term, position)?, term.descending));
    }
    rows.sort_by(|a, b| {
        for &(index, descending) in &keys {
            let ordering = match descending {
                true => compare_values(&b[index], &a[index]),
                false => compare_values(&a[index], &b[index]),
            };
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    });
    Ok(())
}

/// The index of the result column that an `ORDER BY` term names.
fn column_of(columns: &[String], term: &OrderTerm, position: usize) -> Result<usize> {
    let count = columns.len();
    let no_match = || {
        Error::Sql(format!(
            "{} ORDER BY term does not match any column in the result set",
            ordinal(position + 1)
        ))
    };
    match &term.expr {
        // As in `sort_key`, only an integer whose digits fit in 32 bits is a
        // position.
        Expr::Literal(Value::Integer(k)) if k.unsigned_abs() <= i32::MAX as u64 => {
            match usize::try_from(*k) {
                Ok(k) if (1..=count).contains(&k) => Ok(k - 1),
                _ => Err(Error::Sql(format!(
                    "{} ORDER BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            }
        }
        Expr::Column { table: None, name } => columns
            .iter()
            .position(|column| column.eq_ignore_ascii_case(name))
            .ok_or_else(no_match),
        _ => Err(no_match()),
    }
}
