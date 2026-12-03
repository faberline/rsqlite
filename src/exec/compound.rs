//! A compound `SELECT`: each part runs on its own, the rows of the parts are
//! joined by each operator from left to right, then the whole result is
//! sorted and cut by its `ORDER BY` and `LIMIT`.

use super::compare::compare_values;
use super::select::{ordinal, run_select, same_row, QueryResult};
use crate::error::{Error, Result};
use crate::sql::{Compound, Expr, OrderTerm, ResultColumn, Select, SetOp};
use crate::storage::Pager;
use crate::value::Value;
use std::cmp::Ordering;

/// One part of a compound `SELECT`, with the names of its result columns.
type Part<'a> = (&'a Select, Vec<String>);

/// Run a compound `SELECT`.
pub(crate) fn run_compound(pager: &mut Pager, compound: &Compound) -> Result<QueryResult> {
    // The column names are the names of the first `SELECT`.
    let mut result = run_select(pager, &compound.first)?;
    let mut parts: Vec<Part> = vec![(&compound.first, result.columns.clone())];
    for (op, select) in &compound.rest {
        let right = run_select(pager, select)?;
        if right.columns.len() != result.columns.len() {
            return Err(Error::Sql(format!(
                "SELECTs to the left and right of {} do not have the same number of result columns",
                op.name()
            )));
        }
        parts.push((select, right.columns.clone()));
        result.rows = combine(*op, result.rows, right.rows);
    }
    let keys = sort_keys(&compound.order_by, &parts)?;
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
/// is descending. A term is a position of a result column, or a name. A name
/// is looked up in each part, from the left (see `find_column`).
fn sort_keys(order_by: &[OrderTerm], parts: &[Part]) -> Result<Vec<(usize, bool)>> {
    let count = parts.first().map_or(0, |(_, names)| names.len());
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
                Expr::Column { table, name } => {
                    find_column(parts, table.as_deref(), name).ok_or_else(|| no_column(position))?
                }
                _ => return Err(no_column(position)),
            };
            Ok((index, term.descending))
        })
        .collect()
}

/// The first part, from the left, that has a result column for the name
/// `table.name`, and the position of that column in the result. In a part,
/// the column is the first one that is named `name` (only for a name without
/// a table) or whose expression is the column `name`.
fn find_column(parts: &[Part], table: Option<&str>, name: &str) -> Option<usize> {
    parts.iter().find_map(|(select, names)| {
        names.iter().enumerate().position(|(index, column)| {
            (table.is_none() && column.eq_ignore_ascii_case(name))
                || has_column_expression(select, index, table, name)
        })
    })
}

/// Whether the result column `index` of `select` is the column `name` of
/// `table`. A `*` in the part gives no such column, because its columns do
/// not have the positions of the expressions.
fn has_column_expression(select: &Select, index: usize, table: Option<&str>, name: &str) -> bool {
    if select
        .columns
        .iter()
        .any(|column| matches!(column, ResultColumn::Star))
    {
        return false;
    }
    match select.columns.get(index) {
        Some(ResultColumn::Expr {
            expr:
                Expr::Column {
                    table: column_table,
                    name: column_name,
                },
            ..
        }) => {
            column_name.eq_ignore_ascii_case(name)
                && table.is_none_or(|table| match column_table {
                    Some(qualifier) => qualifier.eq_ignore_ascii_case(table),
                    None => from_has_table(select, table),
                })
        }
        _ => false,
    }
}

/// Whether the `FROM` of `select` has a table named `table` or with that alias.
fn from_has_table(select: &Select, table: &str) -> bool {
    select.from.as_ref().is_some_and(|from| {
        std::iter::once(&from.first)
            .chain(from.joins.iter().map(|join| &join.table))
            .any(|found| {
                found.name.eq_ignore_ascii_case(table)
                    || found
                        .alias
                        .as_deref()
                        .is_some_and(|alias| alias.eq_ignore_ascii_case(table))
            })
    })
}

fn no_column(position: usize) -> Error {
    Error::Sql(format!(
        "{} ORDER BY term does not match any column in the result set",
        ordinal(position + 1)
    ))
}
