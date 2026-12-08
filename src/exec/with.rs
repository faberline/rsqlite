//! `WITH`: the common tables that a query can name in `FROM`, and the
//! context of the queries that run now.
//!
//! A common table runs each time a query names it. Its query sees the
//! common tables of its own `WITH` and of the clauses outside it, but not
//! those of the query that names it. Its columns have the affinities of the
//! result columns of its query.

use super::compound::run_compound_typed;
use super::expr::{affinity, Bound, Outer, Test};
use super::select::{numbered, run_select_typed, QueryResult, Rows};
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Affinity, BinaryOp, Query, SchemaName, TableRef, With};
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
    /// The common tables whose queries run now: the clause and the index of
    /// the table in it.
    running: Vec<(Rc<With>, usize)>,
}

impl Context {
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
    let found = cx.withs.iter().enumerate().rev().find_map(|(level, with)| {
        with.tables
            .iter()
            .position(|table| table.name.eq_ignore_ascii_case(&table_ref.name))
            .map(|index| (level, index))
    });
    let Some((level, index)) = found else {
        return Ok(None);
    };
    let with = Rc::clone(&cx.withs[level]);
    let table = &with.tables[index];
    let running = cx
        .running
        .iter()
        .position(|(other, at)| Rc::ptr_eq(other, &with) && *at == index);
    if let Some(position) = running {
        // A compound that reads itself is a recursive query.
        if position + 1 == cx.running.len() && matches!(table.query, Query::Compound(_)) {
            let feature = "a recursive common table expression";
            return Err(Error::Unsupported(feature.to_string()));
        }
        let message = format!("circular reference: {}", table_ref.name);
        return Err(Error::Sql(message));
    }
    let inner = cx.withs.split_off(level + 1);
    cx.running.push((Rc::clone(&with), index));
    let outcome = run_query_typed(pager, &table.query, cx, outer);
    cx.running.pop();
    cx.withs.extend(inner);
    let (result, types) = outcome?;
    let names = if table.columns.is_empty() {
        result.columns
    } else if table.columns.len() == result.columns.len() {
        table.columns.clone()
    } else {
        return Err(Error::Sql(format!(
            "table {} has {} values for {} columns",
            table.name,
            result.columns.len(),
            table.columns.len()
        )));
    };
    let affinities: Vec<_> = types.iter().map(|column| column.affinity).collect();
    let table = Table::view(&table_ref.name, &names, &affinities);
    Ok(Some((table, numbered(result.rows))))
}

/// Run a query that can be a compound. Also gives the type of each result
/// column.
pub(super) fn run_query_typed(
    pager: &mut Pager,
    query: &Query,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    match query {
        Query::Select(select) => run_select_typed(pager, select, cx, outer),
        Query::Compound(compound) => run_compound_typed(pager, compound, cx, outer),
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
