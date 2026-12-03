//! A compound `SELECT`: `UNION`, `UNION ALL`, `INTERSECT` and `EXCEPT`, run
//! left to right. One sort and one limit apply to the whole result.

use super::compare::compare_values;
use super::select::{ordinal, run_select, same_row, QueryResult};
use crate::error::{Error, Result};
use crate::sql::{Compound, Expr, OrderTerm, ResultColumn, Select, SetOp};
use crate::storage::Pager;
use crate::value::Value;

/// Run a compound `SELECT`.
pub(crate) fn run_compound(pager: &mut Pager, compound: &Compound) -> Result<QueryResult> {
    let first = run_select(pager, &compound.first)?;
    let count = first.columns.len();
    let mut names = vec![first.columns];
    let mut rows = first.rows;
    for (op, select) in &compound.rest {
        let part = run_select(pager, select)?;
        if part.columns.len() != count {
            return Err(Error::Sql(format!(
                "SELECTs to the left and right of {} do not have the same number of result columns",
                op.name()
            )));
        }
        rows = combine(*op, rows, part.rows);
        names.push(part.columns);
    }
    let selects: Vec<&Select> = std::iter::once(&compound.first)
        .chain(compound.rest.iter().map(|(_, select)| select))
        .collect();
    let mut indexes = Vec::new();
    for (position, term) in compound.order_by.iter().enumerate() {
        indexes.push(sort_index(position, term, &names, &selects)?);
    }
    // The sort is stable: rows with equal keys keep their order.
    rows.sort_by(|left, right| {
        compound
            .order_by
            .iter()
            .zip(&indexes)
            .map(|(term, &index)| match term.descending {
                true => compare_values(&right[index], &left[index]),
                false => compare_values(&left[index], &right[index]),
            })
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let offset = usize::try_from(compound.offset).unwrap_or(0);
    let limit = compound.limit.and_then(|limit| usize::try_from(limit).ok());
    let rows = rows
        .into_iter()
        .skip(offset)
        .take(limit.unwrap_or(usize::MAX))
        .collect();
    Ok(QueryResult {
        columns: names.swap_remove(0),
        rows,
    })
}

/// The rows of `left` and `right` under one operator. `UNION`, `INTERSECT`
/// and `EXCEPT` keep one row of each class of equal rows, the first one in
/// order. NULL equals NULL here.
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

/// The rows with the first row of each class of equal rows, in order.
fn distinct(rows: impl Iterator<Item = Vec<Value>>) -> Vec<Vec<Value>> {
    let mut kept: Vec<Vec<Value>> = Vec::new();
    for row in rows {
        if !kept.iter().any(|other| same_row(&row, other)) {
            kept.push(row);
        }
    }
    kept
}

/// The index of the result column that a term of `ORDER BY` sorts by.
///
/// An integer is the position of a result column. A name is looked up in
/// each part, left to right, and the first part that has it decides (as the
/// reference version does). `names` and `selects` hold one entry per part.
fn sort_index(
    position: usize,
    term: &OrderTerm,
    names: &[Vec<String>],
    selects: &[&Select],
) -> Result<usize> {
    let count = names[0].len();
    let no_match = || {
        Error::Sql(format!(
            "{} ORDER BY term does not match any column in the result set",
            ordinal(position + 1)
        ))
    };
    match &term.expr {
        Expr::Literal(Value::Integer(k)) => match usize::try_from(*k) {
            Ok(k) if (1..=count).contains(&k) => Ok(k - 1),
            _ => Err(Error::Sql(format!(
                "{} ORDER BY term out of range - should be between 1 and {count}",
                ordinal(position + 1)
            ))),
        },
        Expr::Column { table, name } => names
            .iter()
            .zip(selects)
            .find_map(|(names, select)| part_column(names, select, table.as_deref(), name))
            .ok_or_else(no_match),
        _ => Err(no_match()),
    }
}

/// The index of the column of one part that a name in `ORDER BY` means: a
/// result name (when the name is not qualified), or else a plain column of
/// the part. A result name wins over a column of the same name.
fn part_column(
    names: &[String],
    select: &Select,
    table: Option<&str>,
    name: &str,
) -> Option<usize> {
    if table.is_none() {
        if let Some(index) = names.iter().position(|n| n.eq_ignore_ascii_case(name)) {
            return Some(index);
        }
    }
    // With `*` in the list, the index of a column is not its position in
    // `select.columns`, so such a part is not searched by column.
    if select
        .columns
        .iter()
        .any(|column| matches!(column, ResultColumn::Star))
    {
        return None;
    }
    select.columns.iter().position(|column| match column {
        ResultColumn::Expr {
            expr:
                Expr::Column {
                    table: column_table,
                    name: column_name,
                },
            ..
        } => {
            column_name.eq_ignore_ascii_case(name)
                && match (table, column_table) {
                    (None, _) => true,
                    (Some(qualifier), Some(column_table)) => {
                        column_table.eq_ignore_ascii_case(qualifier)
                    }
                    (Some(qualifier), None) => from_has(select, qualifier),
                }
        }
        _ => false,
    })
}

/// True when a table of `FROM` has this name or alias.
fn from_has(select: &Select, qualifier: &str) -> bool {
    select.from.as_ref().is_some_and(|from| {
        std::iter::once(&from.first)
            .chain(from.joins.iter().map(|join| &join.table))
            .any(|table| {
                table
                    .alias
                    .as_deref()
                    .unwrap_or(&table.name)
                    .eq_ignore_ascii_case(qualifier)
            })
    })
}
