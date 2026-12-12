//! `WITH`: the common tables that a query can name in `FROM`, and the
//! context of the queries that run now.
//!
//! A common table runs each time a query names it. Its query sees the
//! common tables of its own `WITH` and of the clauses outside it, but not
//! those of the query that names it. Its columns have the affinities of the
//! result columns of its query. A compound that reads its own table is a
//! recursive query (see `recursive`).

use super::depth::{too_deep, too_tall, MAX_HEIGHT, MAX_LEVELS};
use super::expr::{affinity, Bound, Outer, Test};
use super::recursive::run_common_compound;
use super::select::{numbered, run_select_typed, QueryResult, Rows};
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Affinity, BinaryOp, CommonTable, Query, SchemaName, TableRef, With};
use crate::storage::Pager;
use crate::value::Value;
use std::rc::Rc;

/// The views and the common tables of the queries that run now.
#[derive(Default)]
pub(super) struct Context {
    /// The names of the views that run now, outside in. A view that reads
    /// itself is an error.
    pub(super) views: Vec<String>,
    /// The `WITH` clauses that the current query sees, outside in.
    withs: Vec<Rc<With>>,
    /// The common tables whose queries run now, outside in.
    running: Vec<Running>,
    /// The next select that runs is a recursive select: it cannot be an
    /// aggregate query.
    pub(super) recursive_select: bool,
    /// The queries that run now, one inside the other (see `depth`).
    levels: usize,
    /// The sum of the heights of the expressions on the way down to the
    /// query that runs now (see `depth`).
    height: usize,
}

/// A common table whose query runs now.
struct Running {
    /// The clause of the table.
    with: Rc<With>,
    /// The index of the table in the clause.
    index: usize,
    /// For a recursive query, after its setup: the table as the recursive
    /// selects read it now.
    step: Option<Step>,
}

/// The table that a recursive select reads: the names and the affinities of
/// its columns, and its rows.
type Step = (Vec<String>, Vec<Option<Affinity>>, Rows);

impl Context {
    /// Run `body` as a query one level deeper. Gives the error of the
    /// reference when the queries are too deep: the check comes before the
    /// query goes in, and the count goes back after it, also after an error.
    pub(super) fn level<T>(&mut self, body: impl FnOnce(&mut Context) -> Result<T>) -> Result<T> {
        if self.levels >= MAX_LEVELS {
            return Err(too_deep());
        }
        self.levels += 1;
        let outcome = body(self);
        self.levels -= 1;
        outcome
    }

    /// Run `body`, a query inside an expression, with `height` more in the
    /// sum of the heights of the expressions. The count goes back after
    /// `body`, also after an error.
    pub(super) fn tall<T>(
        &mut self,
        height: usize,
        body: impl FnOnce(&mut Context) -> Result<T>,
    ) -> Result<T> {
        if self.height + height > MAX_HEIGHT {
            return Err(too_tall());
        }
        self.height += height;
        let outcome = body(self);
        self.height -= height;
        outcome
    }

    /// Run `body` with the tables of `with` in scope.
    pub(super) fn scoped<T>(
        &mut self,
        with: &Option<Rc<With>>,
        body: impl FnOnce(&mut Context) -> Result<T>,
    ) -> Result<T> {
        let Some(with) = with else {
            return body(self);
        };
        self.withs.push(Rc::clone(with));
        let outcome = body(self);
        self.withs.pop();
        outcome
    }

    /// Run `body` with no common table in scope: the query of a view does
    /// not see the common tables of the query that reads the view.
    pub(super) fn outside<T>(&mut self, body: impl FnOnce(&mut Context) -> Result<T>) -> Result<T> {
        let withs = std::mem::take(&mut self.withs);
        let outcome = body(self);
        self.withs = withs;
        outcome
    }

    /// Set the table that the recursive selects of the innermost running
    /// common table read.
    pub(super) fn step(
        &mut self,
        names: Vec<String>,
        affinities: Vec<Option<Affinity>>,
        rows: Rows,
    ) {
        if let Some(running) = self.running.last_mut() {
            running.step = Some((names, affinities, rows));
        }
    }
}

/// The table and the rows of the common table that `table_ref` names, or
/// `None` when no common table in scope has that name. The innermost `WITH`
/// that has the name wins. A name with a schema name is never a common table.
pub(super) fn common_table(
    pager: &mut Pager,
    cx: &mut Context,
    table_ref: &TableRef,
    outer: Option<&Outer>,
) -> Result<Option<(Table, Rows)>> {
    if table_ref.schema != SchemaName::Unspecified {
        return Ok(None);
    }
    let Some((level, index)) = find_common(cx, table_ref) else {
        return Ok(None);
    };
    let with = Rc::clone(&cx.withs[level]);
    let table = &with.tables[index];
    if let Some(done) = running_table(cx, &with, index, table_ref) {
        return done.map(Some);
    }
    let inner = cx.withs.split_off(level + 1);
    cx.running.push(Running {
        with: Rc::clone(&with),
        index,
        step: None,
    });
    // The table of a compound that stands in a place for one `SELECT` is
    // not a level: the parts of the compound are the queries of the level.
    let outcome = if table.wrapper {
        common_query(pager, cx, table, outer)
    } else {
        cx.level(|cx| common_query(pager, cx, table, outer))
    };
    cx.running.pop();
    cx.withs.extend(inner);
    finished_table(table, table_ref, outcome?).map(Some)
}

/// The level and the index of the common table that `table_ref` names.
#[inline(never)]
fn find_common(cx: &Context, table_ref: &TableRef) -> Option<(usize, usize)> {
    cx.withs.iter().enumerate().rev().find_map(|(level, with)| {
        with.tables
            .iter()
            .position(|table| table.name.eq_ignore_ascii_case(&table_ref.name))
            .map(|index| (level, index))
    })
}

/// When the query of the table runs now: a recursive select reads the table
/// of the current step, and any other query is an error. `None` when the
/// query does not run now.
#[inline(never)]
fn running_table(
    cx: &Context,
    with: &Rc<With>,
    index: usize,
    table_ref: &TableRef,
) -> Option<Result<(Table, Rows)>> {
    let running = cx
        .running
        .iter()
        .find(|running| Rc::ptr_eq(&running.with, with) && running.index == index)?;
    let Some((names, affinities, rows)) = &running.step else {
        let message = format!("circular reference: {}", table_ref.name);
        return Some(Err(Error::Sql(message)));
    };
    let table = Table::view(&table_ref.name, names, affinities);
    Some(Ok((table, rows.clone())))
}

/// The table and the rows that the query of the common table `table` gave.
#[inline(never)]
fn finished_table(
    table: &CommonTable,
    table_ref: &TableRef,
    (result, types): (QueryResult, Vec<ColumnType>),
) -> Result<(Table, Rows)> {
    let names = column_names(table, result.columns)?;
    let affinities: Vec<_> = types.iter().map(|column| column.affinity).collect();
    let table = Table::view(&table_ref.name, &names, &affinities);
    Ok((table, numbered(result.rows)))
}

/// Run the query of the common table `table`.
#[inline(never)]
fn common_query(
    pager: &mut Pager,
    cx: &mut Context,
    table: &CommonTable,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    match &table.query {
        Query::Select(select) => run_select_typed(pager, select, cx, outer),
        Query::Compound(compound) => run_common_compound(pager, cx, table, compound, outer),
    }
}

/// The names of the columns of the common table `table`, when its query
/// gives the result columns `columns`.
pub(super) fn column_names(table: &CommonTable, columns: Vec<String>) -> Result<Vec<String>> {
    if table.columns.is_empty() {
        Ok(columns)
    } else if table.columns.len() == columns.len() {
        Ok(table.columns.clone())
    } else {
        Err(Error::Sql(format!(
            "table {} has {} values for {} columns",
            table.name,
            columns.len(),
            table.columns.len()
        )))
    }
}

/// A value of a result column can be a number.
const NUMBER: u8 = 1;
/// A value of a result column can be text.
const TEXT: u8 = 2;
/// A value of a result column can be a blob.
const BLOB: u8 = 4;

/// The type of a result column: its affinity, and the kinds of values that
/// it can hold. A query that reads the result as a table uses them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ColumnType {
    pub(super) affinity: Option<Affinity>,
    /// `NUMBER`, `TEXT` and `BLOB`, or-ed.
    kinds: u8,
}

impl ColumnType {
    /// The type of the result column `bound` over `tables`.
    pub(super) fn of(bound: &Bound, tables: &[Table]) -> ColumnType {
        ColumnType {
            affinity: affinity(bound, tables),
            kinds: kinds(bound, tables),
        }
    }
}

/// The kinds of values that `bound` can give, as SQLite estimates them. A
/// NULL is no kind.
fn kinds(bound: &Bound, tables: &[Table]) -> u8 {
    match bound {
        Bound::Literal(Value::Null) => 0,
        Bound::Literal(Value::Text(_)) => TEXT,
        Bound::Literal(Value::Blob(_)) => BLOB,
        Bound::Binary(BinaryOp::Concat, ..) => TEXT | BLOB,
        Bound::Aggregate(_) | Bound::Function(..) => NUMBER | TEXT | BLOB,
        Bound::Plus(inner) => kinds(inner, tables),
        Bound::Column(_)
        | Bound::Rowid(_)
        | Bound::Cast(..)
        | Bound::Outer(..)
        | Bound::Subquery(Test::Scalar(_), _) => match affinity(bound, tables) {
            Some(Affinity::Integer | Affinity::Real | Affinity::Numeric) => NUMBER | BLOB,
            Some(Affinity::Text) => TEXT | BLOB,
            _ => NUMBER | TEXT | BLOB,
        },
        Bound::Case {
            branches,
            otherwise,
            ..
        } => branches
            .iter()
            .map(|(_, _, then)| then)
            .chain(otherwise.as_deref())
            .fold(0, |all, then| all | kinds(then, tables)),
        _ => NUMBER,
    }
}

/// The types of the result columns of a compound, from the types of the
/// columns of each of its selects. As in SQLite, a column has the affinity
/// of the first select that gives it one. A text affinity becomes no
/// affinity when a later select can give a number, and a numeric affinity
/// when a later select can give text.
pub(super) fn compound_types(parts: &[Vec<ColumnType>]) -> Vec<ColumnType> {
    (0..parts[0].len())
        .map(|column| {
            let mut kinds = 0;
            let mut at = 0;
            while parts[at][column].affinity.is_none() && at + 1 < parts.len() {
                kinds |= parts[at][column].kinds;
                at += 1;
            }
            let later = parts[at + 1..]
                .iter()
                .fold(kinds, |all, part| all | part[column].kinds);
            let affinity = match parts[at][column].affinity {
                Some(Affinity::Text) if later & NUMBER != 0 => Some(Affinity::Blob),
                Some(Affinity::Integer | Affinity::Real | Affinity::Numeric)
                    if later & TEXT != 0 =>
                {
                    Some(Affinity::Blob)
                }
                affinity => affinity,
            };
            let kinds = parts.iter().fold(0, |all, part| all | part[column].kinds);
            ColumnType { affinity, kinds }
        })
        .collect()
}
