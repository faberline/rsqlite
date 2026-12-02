//! A compound `SELECT`: each part runs on its own, the rows of the parts are
//! joined by each operator from left to right, then the whole result is
//! sorted and cut by its `ORDER BY` and `LIMIT`.

use super::compare::compare_values;
use super::select::{ordinal, run_select, same_row, QueryResult};
use crate::error::{Error, Result};
use crate::sql::{Compound, Expr, OrderTerm, SetOp};
use crate::storage::Pager;
use crate::value::Value;
use std::cmp::Ordering;

/// Run a compound `SELECT`.
pub(crate) fn run_compound(pager: &mut Pager, compound: &Compound) -> Result<QueryResult> {
    // The column names are the names of the first `SELECT`.
    let mut result = run_select(pager, &compound.first)?;
    for (op, select) in &compound.rest {
        let right = run_select(pager, select)?;
        if right.columns.len() != result.columns.len() {
            return Err(Error::Sql(format!(
                "SELECTs to the left and right of {} do not have the same number of result columns",
                op.name()
            )));
        }
        result.rows = combine(*op, result.rows, right.rows);
    }
    let keys = sort_keys(&compound.order_by, &result.columns)?;
    result.rows.sort_by(|left, right| {
        keys.iter()
            .map(|&(index, descending)| match descending {
                true => compare_values(&right[index], &left[index]),
                false => compare_values(&left[index], &right[index]),
            })
            .find(|order| order.is_ne())
            .unwrap_or(Ordering::Equal)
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

/// The rows that the operator gives from the rows of its two sides. NULL
/// equals NULL when rows are compared, as in `same_row`.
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

/// The first row of each class of equal rows, in the order of the rows.
fn distinct(rows: impl Iterator<Item = Vec<Value>>) -> Vec<Vec<Value>> {
    let mut unique: Vec<Vec<Value>> = Vec::new();
    for row in rows {
        if !unique.iter().any(|seen| same_row(seen, &row)) {
            unique.push(row);
        }
    }
    unique
}

/// The result column that each term of `ORDER BY` sorts by, and whether it
/// is descending. A term is a position of a result column, or the name of
/// one: the names of the first `SELECT`.
fn sort_keys(order_by: &[OrderTerm], columns: &[String]) -> Result<Vec<(usize, bool)>> {
    let count = columns.len();
    order_by
        .iter()
        .enumerate()
        .map(|(position, term)| {
            let index = match &term.expr {
                Expr::Literal(Value::Integer(k)) => match usize::try_from(*k) {
                    Ok(k) if (1..=count).contains(&k) => k - 1,
                    _ => {
                        return Err(Error::Sql(format!(
                            "{} ORDER BY term out of range - should be between 1 and {count}",
                            ordinal(position + 1)
                        )))
                    }
                },
                Expr::Column { table: None, name } => columns
                    .iter()
                    .position(|column| column.eq_ignore_ascii_case(name))
                    .ok_or_else(|| no_column(position))?,
                _ => return Err(no_column(position)),
            };
            Ok((index, term.descending))
        })
        .collect()
}

fn no_column(position: usize) -> Error {
    Error::Sql(format!(
        "{} ORDER BY term does not match any column in the result set",
        ordinal(position + 1)
    ))
}
