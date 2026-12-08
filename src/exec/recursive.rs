//! A recursive common table: a compound whose last selects read the table
//! itself.
//!
//! The selects before the first recursive select are the setup. Their rows
//! go into a queue. Each step takes the first row from the queue, gives it
//! as a result row, and runs each recursive select with that row as the
//! whole table. The rows of the recursive selects go into the queue. Without
//! `ORDER BY` the queue is first in, first out. With `ORDER BY` the step takes
//! the smallest row, and of equal rows the oldest one. After `UNION` a row
//! that was in the queue before does not go into it again. `LIMIT` stops
//! after that many result rows, and `OFFSET` skips result rows. A loop does
//! the steps, so a deep recursion uses no stack.

use super::compound::{
    compare_rows, order_indexes, parts_of, run_compound_typed, run_parts, same_count, Parts,
};
use super::expr::Outer;
use super::select::{run_select_typed, QueryResult};
use super::with::{column_names, compound_types, ColumnType, Context};
use crate::error::{Error, Result};
use crate::sql::{count_names, CommonTable, Compound, SchemaName, Select, SetOp, With};
use crate::storage::Pager;
use crate::value::Value;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

/// Run the compound of the common table `table`, as a recursive query when
/// it reads `table`.
pub(super) fn run_common_compound(
    pager: &mut Pager,
    cx: &mut Context,
    table: &CommonTable,
    compound: &Compound,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    match recursive_start(compound, &table.name)? {
        None => run_compound_typed(pager, compound, cx, outer),
        Some(start) => run_recursive(pager, cx, table, compound, start, outer),
    }
}

/// The index in `compound.rest` of the first recursive select, or `None`
/// when the compound is not recursive. As in SQLite, the recursive selects
/// are the last selects that have the operator of the last select (`UNION`
/// or `UNION ALL`) and name the table `name` in their `FROM`. Each of them
/// names it once, and no other place of the compound names it. A `WITH`
/// of the compound that has a table `name` does not change which selects
/// are recursive; then the setup reads that table.
fn recursive_start(compound: &Compound, name: &str) -> Result<Option<usize>> {
    let last = compound.rest[compound.rest.len() - 1].0;
    if !matches!(last, SetOp::Union | SetOp::UnionAll) {
        return Ok(None);
    }
    let mut start = compound.rest.len();
    while start > 0 && compound.rest[start - 1].0 == last {
        match from_names(&compound.rest[start - 1].1, name) {
            0 => break,
            1 => start -= 1,
            _ => {
                let message = format!("multiple references to recursive table: {name}");
                return Err(Error::Sql(message));
            }
        }
    }
    if start == compound.rest.len() {
        return Ok(None);
    }
    let setup = std::iter::once(&compound.first)
        .chain(compound.rest[..start].iter().map(|(_, select)| select));
    for select in setup {
        if inner_table(compound, name).is_none() && count_names(select, name) > 0 {
            return Err(Error::Sql(format!("circular reference: {name}")));
        }
    }
    for (_, select) in &compound.rest[start..] {
        if count_names(select, name) > 1 {
            return Err(Error::Sql(format!("multiple recursive references: {name}")));
        }
    }
    Ok(Some(start))
}

/// The index of the table `name` in the `WITH` of `compound`, if it has one.
fn inner_table(compound: &Compound, name: &str) -> Option<usize> {
    compound.with.as_ref().and_then(|with| {
        with.tables
            .iter()
            .position(|table| table.name.eq_ignore_ascii_case(name))
    })
}

/// The `WITH` of `compound` as the recursive selects see it: with no table
/// `name`, because for them `name` is the recursive table.
fn step_with(compound: &Compound, name: &str) -> Option<Rc<With>> {
    let mut with = With::clone(compound.with.as_ref()?);
    with.tables.remove(inner_table(compound, name)?);
    Some(Rc::new(with))
}

/// The number of tables in the `FROM` of `select` (not in its subqueries)
/// that are `name` with no schema name.
fn from_names(select: &Select, name: &str) -> usize {
    select.from.as_ref().map_or(0, |from| {
        std::iter::once(&from.first)
            .chain(from.joins.iter().map(|join| &join.table))
            .filter(|table| {
                table.subquery.is_none()
                    && table.schema == SchemaName::Unspecified
                    && table.name.eq_ignore_ascii_case(name)
            })
            .count()
    })
}

/// Run the recursive compound of `table`. The recursive selects start at
/// `start` in `compound.rest`.
fn run_recursive(
    pager: &mut Pager,
    cx: &mut Context,
    table: &CommonTable,
    compound: &Compound,
    start: usize,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    let (setup, steps) = compound.rest.split_at(start);
    let Parts {
        mut names,
        mut types,
        rows: setup_rows,
    } = cx.scoped(&compound.with, |cx| {
        run_parts(pager, &compound.first, setup, cx, outer)
    })?;
    let with = step_with(compound, &table.name).or_else(|| compound.with.clone());
    let columns = names[0].clone();
    let table_columns = column_names(table, columns.clone())?;
    // Each recursive select runs once on no row first: for the number, the
    // names and the types of its result columns, and for its errors.
    cx.step(
        table_columns.clone(),
        affinities(&compound_types(&types)),
        Vec::new(),
    );
    for (op, select) in steps {
        cx.recursive_select = true;
        let (result, part_types) =
            cx.scoped(&with, |cx| run_select_typed(pager, select, cx, outer))?;
        same_count(*op, columns.len(), result.columns.len())?;
        names.push(result.columns);
        types.push(part_types);
    }
    let types = compound_types(&types);
    let order = order_indexes(&compound.order_by, &names, &parts_of(compound))?;
    let mut queue = Queue {
        rows: VecDeque::new(),
        seen: (steps[steps.len() - 1].0 == SetOp::Union).then(HashSet::new),
        order,
    };
    for row in setup_rows {
        queue.push(row);
    }
    let mut skip = usize::try_from(compound.offset).unwrap_or(0);
    let limit = compound.limit.and_then(|limit| usize::try_from(limit).ok());
    let limit = limit.unwrap_or(usize::MAX);
    let table_affinities = affinities(&types);
    let mut rows = Vec::new();
    while rows.len() < limit {
        let Some(row) = queue.rows.pop_front() else {
            break;
        };
        if skip > 0 {
            skip -= 1;
        } else {
            rows.push(row.clone());
            if rows.len() == limit {
                break;
            }
        }
        cx.step(
            table_columns.clone(),
            table_affinities.clone(),
            vec![(1, row)],
        );
        for (_, select) in steps {
            let (result, _) = cx.scoped(&with, |cx| run_select_typed(pager, select, cx, outer))?;
            for new in result.rows {
                queue.push(new);
            }
        }
    }
    Ok((QueryResult { columns, rows }, types))
}

/// The affinity of each column of `types`.
fn affinities(types: &[ColumnType]) -> Vec<Option<crate::sql::Affinity>> {
    types.iter().map(|column| column.affinity).collect()
}

/// The rows that wait for their step.
struct Queue {
    /// The rows, in the order of their steps.
    rows: VecDeque<Vec<Value>>,
    /// After `UNION`: each row that was in the queue.
    seen: Option<HashSet<Vec<Key>>>,
    /// The terms of `ORDER BY`, as [`order_indexes`] gives them.
    order: Vec<(usize, bool)>,
}

impl Queue {
    /// Put `row` after the rows that are not greater than it.
    fn push(&mut self, row: Vec<Value>) {
        if let Some(seen) = &mut self.seen {
            if !seen.insert(row.iter().map(Key::of).collect()) {
                return;
            }
        }
        let order = &self.order;
        let at = self
            .rows
            .partition_point(|other| compare_rows(order, other, &row).is_le());
        self.rows.insert(at, row);
    }
}

/// A value as `UNION` compares it: an integer and a real with the same
/// value are equal, and NULL equals NULL.
#[derive(Hash, PartialEq, Eq)]
enum Key {
    Null,
    Integer(i64),
    Real(u64),
    Text(String),
    Blob(Vec<u8>),
}

impl Key {
    fn of(value: &Value) -> Key {
        match value {
            Value::Null => Key::Null,
            Value::Integer(n) => Key::Integer(*n),
            // A real in the range of an integer that has no fraction equals
            // that integer.
            Value::Real(r) if r.abs() < 9.0e18 && r.fract() == 0.0 => Key::Integer(*r as i64),
            Value::Real(r) => Key::Real(r.to_bits()),
            Value::Text(text) => Key::Text(text.clone()),
            Value::Blob(bytes) => Key::Blob(bytes.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integer_and_an_equal_real_are_one_key() {
        assert!(Key::of(&Value::Integer(2)) == Key::of(&Value::Real(2.0)));
        assert!(Key::of(&Value::Integer(0)) == Key::of(&Value::Real(-0.0)));
        assert!(Key::of(&Value::Real(2.5)) == Key::of(&Value::Real(2.5)));
        assert!(Key::of(&Value::Real(2.5)) != Key::of(&Value::Integer(2)));
        assert!(Key::of(&Value::Real(1e19)) != Key::of(&Value::Integer(i64::MAX)));
        assert!(Key::of(&Value::Text("1".into())) != Key::of(&Value::Integer(1)));
        assert!(Key::of(&Value::Blob(vec![1])) != Key::of(&Value::Text("\u{1}".into())));
        assert!(Key::of(&Value::Null) == Key::of(&Value::Null));
    }
}
