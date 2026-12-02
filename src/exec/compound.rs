//! A compound `SELECT`: each part runs on its own, then the rows of the parts
//! are combined from left to right, sorted and limited once for the result.

use super::compare::compare_values;
use super::select::{ordinal, run_select, same_row, QueryResult};
use crate::error::{Error, Result};
use crate::sql::{Compound, Expr, OrderTerm, SetOp};
use crate::storage::Pager;
use crate::value::Value;

/// Run a compound `SELECT`.
pub(crate) fn run_compound(pager: &mut Pager, compound: &Compound) -> Result<QueryResult> {
    let mut result = run_select(pager, &compound.first)?;
    for (op, select) in &compound.rest {
        let right = run_select(pager, select)?;
        if right.columns.len() != result.columns.len() {
            return Err(Error::Sql(format!(
                "SELECTs to the left and right of {} do not have the same number of result columns",
                op.name()
            )));
        }
        let left = std::mem::take(&mut result.rows);
        result.rows = combine(*op, left, right.rows);
    }

    // The result columns are the names of the first part. Each term of
    // `ORDER BY` is a column of the result, by its position or its name.
    let keys = sort_columns(&compound.order_by, &result.columns)?;
    // The sort is stable: rows with equal keys keep their order.
    result.rows.sort_by(|left, right| {
        keys.iter()
            .zip(&compound.order_by)
            .map(|(&index, term)| match term.descending {
                true => compare_values(&right[index], &left[index]),
                false => compare_values(&left[index], &right[index]),
            })
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let offset = usize::try_from(compound.offset).unwrap_or(0);
    let limit = compound.limit.and_then(|limit| usize::try_from(limit).ok());
    let rows = result
        .rows
        .into_iter()
        .skip(offset)
        .take(limit.unwrap_or(usize::MAX))
        .collect();
    Ok(QueryResult {
        columns: result.columns,
        rows,
    })
}

/// The rows that `left` and `right` give under `op`. Equal rows are the
/// rows that `compare_values` says are equal in every column (NULL equals
/// NULL).
fn combine(op: SetOp, left: Vec<Vec<Value>>, right: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    match op {
        SetOp::UnionAll => {
            let mut rows = left;
            rows.extend(right);
            rows
        }
        SetOp::Union => {
            let mut rows = left;
            rows.extend(right);
            distinct(rows)
        }
        SetOp::Intersect => distinct(
            left.into_iter()
                .filter(|row| right.iter().any(|other| same_row(row, other)))
                .collect(),
        ),
        SetOp::Except => distinct(
            left.into_iter()
                .filter(|row| !right.iter().any(|other| same_row(row, other)))
                .collect(),
        ),
    }
}

/// The first row of each class of equal rows, in order.
fn distinct(rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    let mut unique: Vec<Vec<Value>> = Vec::new();
    for row in rows {
        if !unique.iter().any(|seen| same_row(seen, &row)) {
            unique.push(row);
        }
    }
    unique
}

/// The index of the result column that each term of `ORDER BY` sorts by.
fn sort_columns(order_by: &[OrderTerm], columns: &[String]) -> Result<Vec<usize>> {
    let count = columns.len();
    order_by
        .iter()
        .enumerate()
        .map(|(position, term)| match &term.expr {
            Expr::Literal(Value::Integer(k)) => match usize::try_from(*k) {
                Ok(k) if (1..=count).contains(&k) => Ok(k - 1),
                _ => Err(Error::Sql(format!(
                    "{} ORDER BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            },
            Expr::Column { table: None, name } => columns
                .iter()
                .position(|column| column.eq_ignore_ascii_case(name))
                .ok_or_else(|| no_match(position)),
            _ => Err(no_match(position)),
        })
        .collect()
}

fn no_match(position: usize) -> Error {
    Error::Sql(format!(
        "{} ORDER BY term does not match any column in the result set",
        ordinal(position + 1)
    ))
}
