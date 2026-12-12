//! Expressions with their names bound to the columns of the tables of a
//! `FROM` clause.
//!
//! The row of a join is the values of all its tables, one table after
//! another. A column is an index into that row, and a rowid names the table
//! whose rowid it is. A rowid is `None` for a table with no row in the row
//! (a left join found no match), and it reads as NULL.

use super::arith::{arith, bit_not, negate};
use super::cast::cast;
use super::compare::{and, compare, conversion, from_truth, or, truth, Conversion};
use super::condition::holds;
use super::function;
use super::lookup::constant;
use super::pattern::{escape_of, pattern_value, Escape};
use super::select::QueryResult;
use super::table::{Column, Table};
use super::trigger::raise_error;
use crate::error::{Error, Result};
use crate::sql::{
    Affinity, AggregateFunc, BinaryOp, CompareOp, ConflictAction, Expr, PatternOp, Select,
    SubqueryTest,
};
use crate::value::Value;
use std::cell::Cell;

/// The names that mean the rowid when no column has that name.
pub(crate) const ROWID_NAMES: [&str; 3] = ["rowid", "oid", "_rowid_"];

/// An expression that is ready to run on a row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bound {
    Literal(Value),
    /// The column with this index in the row of the tables.
    Column(usize),
    /// The rowid of the table with this index in the `FROM` clause.
    Rowid(usize),
    Not(Box<Bound>),
    Compare(CompareOp, Conversion, Box<Bound>, Box<Bound>),
    And(Box<Bound>, Box<Bound>),
    Or(Box<Bound>, Box<Bound>),
    Binary(BinaryOp, Box<Bound>, Box<Bound>),
    Negate(Box<Bound>),
    BitNot(Box<Bound>),
    /// `+value`: the value, with no affinity.
    Plus(Box<Bound>),
    /// An `AND` or an `OR` that one side decided: see `fold`. It has the
    /// value, and the whole `AND` or `OR` that does not run.
    Folded(Value, Box<Bound>),
    /// CAST(value AS type), with the affinity of the type.
    Cast(Affinity, Box<Bound>),
    /// `value [NOT] LIKE pattern [ESCAPE c]` or `value [NOT] GLOB pattern`.
    Pattern {
        op: PatternOp,
        negated: bool,
        escape: Escape,
        value: Box<Bound>,
        pattern: Box<Bound>,
    },
    /// The result of the aggregate call with this index in the `SELECT`.
    Aggregate(usize),
    /// `value [NOT] BETWEEN low AND high`. Each bound has the conversion of
    /// its comparison with the value.
    Between {
        negated: bool,
        value: Box<Bound>,
        low: (Conversion, Box<Bound>),
        high: (Conversion, Box<Bound>),
    },
    /// `value IS [NOT] TRUE` or `value IS [NOT] FALSE`: see `Expr::IsTruth`.
    IsTruth {
        negated: bool,
        value: Box<Bound>,
        truth: bool,
    },
    /// `value [NOT] IN (items)`. The conversion is the one of the affinity of
    /// the value.
    InList(Conversion, bool, Box<Bound>, Vec<Bound>),
    /// `CASE [base] WHEN when THEN then ... [ELSE otherwise] END`. Each
    /// branch has the conversion of its comparison with the base.
    Case {
        base: Option<Box<Bound>>,
        branches: Vec<(Conversion, Bound, Bound)>,
        otherwise: Option<Box<Bound>>,
    },
    /// `name(args)` of a scalar function. The name is in lower case.
    Function(String, Vec<Bound>),
    /// A value, its affinity, and the name of the column it comes from:
    /// see `Expr::Outer`.
    Outer(Value, Option<Affinity>, Option<String>),
    /// A subquery that runs for each row: see `Expr::Inner`.
    Subquery(Test, Box<Select>),
    /// `RAISE` in a trigger: see `Expr::Raise`. Its value is an error.
    Raise(ConflictAction, Option<Box<Bound>>),
}

/// What a subquery gives: see [`SubqueryTest`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Test {
    /// With the affinity of the result column.
    Scalar(Option<Affinity>),
    Exists,
    /// `value [NOT] IN (SELECT ...)`, with the conversion of the affinities
    /// of the value and of the result column, and the values of an
    /// uncorrelated subquery.
    In(Conversion, bool, Box<Bound>, Option<Vec<Value>>),
}

/// An aggregate call of a `SELECT`, with its argument bound to the columns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AggregateSpec {
    pub(crate) func: AggregateFunc,
    pub(crate) arg: Option<Bound>,
    pub(crate) distinct: bool,
    pub(crate) separator: Option<Bound>,
}

/// One row of the tables of a `FROM` clause: the rowid of each table, and
/// the values of all their columns.
pub(crate) struct Row<'a> {
    pub(crate) rowids: &'a [Option<i64>],
    pub(crate) values: &'a [Value],
    /// Runs a correlated subquery for this row. Only a `SELECT` has one: no
    /// other statement has a correlated subquery.
    pub(crate) inner: Option<RunInner<'a>>,
}

/// Runs a subquery with the rowids and the values of one row of the query
/// that has it.
pub(crate) type RunInner<'a> = &'a dyn Fn(&Select, &[Option<i64>], &[Value]) -> Result<QueryResult>;

/// One row of a query that has a subquery: the scope that the names of the
/// subquery can come from when the subquery has no column with that name.
/// `parent` is the query outside this one, if any.
pub(crate) struct Outer<'a> {
    pub(crate) tables: &'a [Table],
    pub(crate) rowids: &'a [Option<i64>],
    pub(crate) values: &'a [Value],
    /// Set when a subquery reads a column of this row.
    pub(crate) used: &'a Cell<bool>,
    pub(crate) parent: Option<&'a Outer<'a>>,
}

/// The value of `qualifier.name` in the nearest outer query that has the
/// column, or `None` when none has it.
pub(crate) fn outer_column(
    qualifier: &Option<String>,
    name: &str,
    mut outer: Option<&Outer>,
) -> Result<Option<Expr>> {
    while let Some(frame) = outer {
        match resolve(qualifier, name, frame.tables) {
            Ok(bound) => {
                frame.used.set(true);
                let row = Row {
                    rowids: frame.rowids,
                    values: frame.values,
                    inner: None,
                };
                let value = eval(&bound, &row)?;
                return Ok(Some(Expr::Outer {
                    value,
                    affinity: affinity(&bound, frame.tables),
                    name: column_name(&bound, frame.tables),
                }));
            }
            Err(error) if !is_no_such_column(&error) => return Err(error),
            Err(_) => outer = frame.parent,
        }
    }
    Ok(None)
}

/// Whether the name of a column binds in `tables`. A name that no table has
/// gives `Ok(false)`; an ambiguous name gives its error.
pub(crate) fn has_column(qualifier: &Option<String>, name: &str, tables: &[Table]) -> Result<bool> {
    match resolve(qualifier, name, tables) {
        Ok(_) => Ok(true),
        Err(error) if is_no_such_column(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

fn is_no_such_column(error: &Error) -> bool {
    matches!(error, Error::Sql(message) if message.starts_with("no such column: "))
}

fn no_such_column(table: &Option<String>, name: &str) -> Error {
    let qualifier = table.as_ref().map(|t| format!("{t}.")).unwrap_or_default();
    Error::Sql(format!("no such column: {qualifier}{name}"))
}

fn ambiguous(name: &str) -> Error {
    Error::Sql(format!("ambiguous column name: {name}"))
}

fn is_rowid_name(name: &str) -> bool {
    ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r))
}

/// The index in the row of the first column of the table `source`.
fn offset_of(tables: &[Table], source: usize) -> usize {
    tables[..source].iter().map(|t| t.columns.len()).sum()
}

/// The column with this index in the row of the tables.
pub(crate) fn column_at(tables: &[Table], index: usize) -> &Column {
    tables
        .iter()
        .flat_map(|table| table.columns.iter())
        .nth(index)
        .expect("a bound column is a column of the tables")
}

/// Bind the names in `expr` to the columns of `tables`. An empty list is a
/// `SELECT` without `FROM`, which has no columns. An aggregate call is an
/// error here.
pub(crate) fn bind(expr: &Expr, tables: &[Table]) -> Result<Bound> {
    bind_with(expr, tables, &mut None)
}

/// Bind the names in a `WHERE`, an `ON` or a `HAVING`. The terms of the
/// `AND` chain at its top do not fold: the reference splits that chain and
/// runs each term, the terms that read no row first, in order. Each term
/// binds as `bind_with` does, so a fold below the chain is the same.
pub(crate) fn bind_condition(
    expr: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    match expr {
        Expr::And(left, right) => {
            let left = bind_condition(left, tables, aggregates)?;
            let right = bind_condition(right, tables, aggregates)?;
            Ok(Bound::And(Box::new(left), Box::new(right)))
        }
        other => bind_with(other, tables, aggregates),
    }
}

/// Bind the names in `expr`. An aggregate call is added to `aggregates`, and
/// the bound expression reads its result. With `None` an aggregate call is an
/// error: the clause does not allow one.
///
/// A deep expression has one frame of this function for each level. So each
/// arm that has more than a call is a function of its own, and the frame of
/// this function stays small (see `depth`). The small arms are part of this
/// function in a release build, where it is fast, and are functions of their
/// own in a debug build, where the frame of this function would be large.
pub(crate) fn bind_with(
    expr: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    match expr {
        Expr::Literal(value) => Ok(Bound::Literal(value.clone())),
        Expr::Outer {
            value,
            affinity,
            name,
        } => Ok(Bound::Outer(value.clone(), *affinity, name.clone())),
        Expr::Inner {
            test,
            affinity,
            select,
        } => bind_inner(test, *affinity, select, tables, aggregates),
        // A `SELECT` replaces its subqueries before it binds, so only the
        // statements without that step reach this arm.
        Expr::Subquery(_) | Expr::Exists(_) | Expr::InSelect { .. } => {
            Err(Error::Unsupported("a subquery in this place".to_string()))
        }
        Expr::Raise { action, message } => bind_raise(*action, message, tables, aggregates),
        Expr::Function { name, args } => bind_function(name, args, tables, aggregates),
        Expr::Column {
            table: qualifier,
            name,
        } => resolve(qualifier, name, tables),
        Expr::Not(inner) => bind_unary(inner, tables, aggregates, Bound::Not),
        Expr::Negate(inner) => bind_unary(inner, tables, aggregates, Bound::Negate),
        Expr::BitNot(inner) => bind_unary(inner, tables, aggregates, Bound::BitNot),
        Expr::Plus(inner) => bind_unary(inner, tables, aggregates, Bound::Plus),
        Expr::Compare(op, left, right) => bind_compare(*op, left, right, tables, aggregates),
        Expr::And(left, right) => bind_fold(true, left, right, tables, aggregates),
        Expr::Or(left, right) => bind_fold(false, left, right, tables, aggregates),
        Expr::Binary(op, left, right) => bind_binary(*op, left, right, tables, aggregates),
        Expr::Cast { value, affinity } => bind_unary_with(value, tables, aggregates, |inner| {
            Bound::Cast(*affinity, inner)
        }),
        Expr::Pattern {
            op,
            negated,
            value,
            pattern,
            escape,
        } => bind_pattern(*op, *negated, value, pattern, escape, tables, aggregates),
        Expr::Between {
            negated,
            value,
            low,
            high,
        } => bind_between(*negated, value, low, high, tables, aggregates),
        Expr::IsTruth {
            negated,
            value,
            truth,
        } => bind_unary_with(value, tables, aggregates, |inner| Bound::IsTruth {
            negated: *negated,
            value: inner,
            truth: *truth,
        }),
        Expr::InList {
            negated,
            value,
            list,
        } => bind_in_list(*negated, value, list, tables, aggregates),
        Expr::Case {
            base,
            branches,
            otherwise,
        } => bind_case(base, branches, otherwise, tables, aggregates),
        Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        } => bind_aggregate(*func, arg, *distinct, separator, tables, aggregates),
    }
}

/// A node with one child: `make` gives the bound node of the bound child.
#[inline(never)]
fn bind_unary(
    inner: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
    make: fn(Box<Bound>) -> Bound,
) -> Result<Bound> {
    Ok(make(Box::new(bind_with(inner, tables, aggregates)?)))
}

/// [`bind_unary`] for a node that has more than the child.
#[inline(never)]
fn bind_unary_with(
    inner: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
    make: impl FnOnce(Box<Bound>) -> Bound,
) -> Result<Bound> {
    Ok(make(Box::new(bind_with(inner, tables, aggregates)?)))
}

#[inline(never)]
fn bind_inner(
    test: &SubqueryTest,
    column: Option<Affinity>,
    select: &Select,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let test = match test {
        SubqueryTest::Scalar => Test::Scalar(column),
        SubqueryTest::Exists => Test::Exists,
        SubqueryTest::In {
            negated,
            value,
            list,
        } => {
            let value = bind_with(value, tables, aggregates)?;
            let convert = conversion(affinity(&value, tables), column);
            Test::In(convert, *negated, Box::new(value), list.clone())
        }
    };
    Ok(Bound::Subquery(test, Box::new(select.clone())))
}

#[inline(never)]
fn bind_raise(
    action: ConflictAction,
    message: &Option<Box<Expr>>,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    Ok(Bound::Raise(
        action,
        match message {
            Some(message) => Some(Box::new(bind_with(message, tables, aggregates)?)),
            None => None,
        },
    ))
}

#[inline(never)]
fn bind_function(
    name: &str,
    args: &[Expr],
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    Ok(Bound::Function(
        name.to_ascii_lowercase(),
        args.iter()
            .map(|arg| bind_with(arg, tables, aggregates))
            .collect::<Result<Vec<_>>>()?,
    ))
}

#[inline(never)]
fn bind_compare(
    op: CompareOp,
    left: &Expr,
    right: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let (left, right) = bind_pair(left, right, tables, aggregates)?;
    let convert = conversion(affinity(&left, tables), affinity(&right, tables));
    Ok(Bound::Compare(op, convert, left, right))
}

#[inline(never)]
fn bind_fold(
    and: bool,
    left: &Expr,
    right: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let (left, right) = bind_pair(left, right, tables, aggregates)?;
    Ok(fold(and, left, right))
}

#[inline(never)]
fn bind_binary(
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let (left, right) = bind_pair(left, right, tables, aggregates)?;
    Ok(Bound::Binary(op, left, right))
}

#[inline(never)]
fn bind_pattern(
    op: PatternOp,
    negated: bool,
    value: &Expr,
    pattern: &Expr,
    escape: &Option<Box<Expr>>,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let (value, pattern) = bind_pair(value, pattern, tables, aggregates)?;
    let escape = match escape.as_deref().map(constant) {
        None => Escape::None,
        Some(Some(literal)) => escape_of(literal)?,
        Some(None) => {
            return Err(Error::Unsupported(
                "an ESCAPE that is not a constant".into(),
            ))
        }
    };
    Ok(Bound::Pattern {
        op,
        negated,
        escape,
        value,
        pattern,
    })
}

#[inline(never)]
fn bind_between(
    negated: bool,
    value: &Expr,
    low: &Expr,
    high: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let value = bind_with(value, tables, aggregates)?;
    let (low, high) = bind_pair(low, high, tables, aggregates)?;
    let own = affinity(&value, tables);
    Ok(Bound::Between {
        negated,
        value: Box::new(value),
        low: (conversion(own, affinity(&low, tables)), low),
        high: (conversion(own, affinity(&high, tables)), high),
    })
}

#[inline(never)]
fn bind_in_list(
    negated: bool,
    value: &Expr,
    list: &[Expr],
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let value = bind_with(value, tables, aggregates)?;
    let convert = conversion(affinity(&value, tables), None);
    let items = list
        .iter()
        .map(|item| bind_with(item, tables, aggregates))
        .collect::<Result<Vec<Bound>>>()?;
    Ok(Bound::InList(convert, negated, Box::new(value), items))
}

#[inline(never)]
fn bind_case(
    base: &Option<Box<Expr>>,
    branches: &[(Expr, Expr)],
    otherwise: &Option<Box<Expr>>,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let base = base
        .as_deref()
        .map(|base| bind_with(base, tables, aggregates))
        .transpose()?;
    let base_affinity = base.as_ref().and_then(|base| affinity(base, tables));
    let mut bound_branches = Vec::new();
    for (when, then) in branches {
        let when = bind_with(when, tables, aggregates)?;
        // Without a base there is no comparison, so no conversion.
        let convert = match base {
            Some(_) => conversion(base_affinity, affinity(&when, tables)),
            None => Conversion::None,
        };
        bound_branches.push((convert, when, bind_with(then, tables, aggregates)?));
    }
    let otherwise = otherwise
        .as_deref()
        .map(|otherwise| bind_with(otherwise, tables, aggregates))
        .transpose()?;
    Ok(Bound::Case {
        base: base.map(Box::new),
        branches: bound_branches,
        otherwise: otherwise.map(Box::new),
    })
}

#[inline(never)]
fn bind_aggregate(
    func: AggregateFunc,
    arg: &Option<Box<Expr>>,
    distinct: bool,
    separator: &Option<Box<Expr>>,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let Some(specs) = aggregates.as_mut() else {
        let name = func.name();
        return Err(Error::Sql(format!("misuse of aggregate function {name}()")));
    };
    // The argument of an aggregate has no aggregate in it.
    let arg = arg
        .as_deref()
        .map(|arg| bind_with(arg, tables, &mut None))
        .transpose()?;
    let separator = separator
        .as_deref()
        .map(|sep| bind_with(sep, tables, &mut None))
        .transpose()?;
    specs.push(AggregateSpec {
        func,
        arg,
        distinct,
        separator,
    });
    Ok(Bound::Aggregate(specs.len() - 1))
}

/// `left AND right` (`and`) or `left OR right`. A side that is an integer
/// literal can decide the value, and then the other side does not run: `0`
/// makes `AND` 0, and a number from 1 to 2147483647 makes `OR` 1. A side
/// that folded is such a literal too. The other side is bound before, so its
/// errors and its aggregates stay.
fn fold(and: bool, left: Box<Bound>, right: Box<Bound>) -> Bound {
    // SQLite reads only a number of 32 bits as such a literal.
    let truth = |bound: &Bound| match bound {
        Bound::Literal(Value::Integer(i)) | Bound::Folded(Value::Integer(i), _) => match *i {
            0 => Some(false),
            1..=0x7fff_ffff => Some(true),
            _ => None,
        },
        _ => None,
    };
    let decided = match (truth(&left), truth(&right)) {
        (Some(side), _) | (_, Some(side)) if side != and => Some(side),
        (Some(side), Some(_)) => Some(side),
        _ => None,
    };
    let whole = if and {
        Bound::And(left, right)
    } else {
        Bound::Or(left, right)
    };
    match decided {
        Some(value) => Bound::Folded(Value::Integer(i64::from(value)), Box::new(whole)),
        None => whole,
    }
}

fn bind_pair(
    left: &Expr,
    right: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<(Box<Bound>, Box<Bound>)> {
    let left = Box::new(bind_with(left, tables, aggregates)?);
    let right = Box::new(bind_with(right, tables, aggregates)?);
    Ok((left, right))
}

/// Find the column that `qualifier.name` (or `name`) means.
///
/// With a qualifier, the table is the one whose name is the qualifier. Without
/// one, the name must be the name of a column of exactly one table. A rowid
/// name is a column name only when no column has it. Then it is the rowid of
/// the only table, and with two or more tables it is ambiguous. Without a
/// qualifier, the excluded row of an upsert (`Table::excluded`) loses to the
/// other tables.
fn resolve(qualifier: &Option<String>, name: &str, tables: &[Table]) -> Result<Bound> {
    if let Some(q) = qualifier {
        let source = tables
            .iter()
            .position(|table| table.name.eq_ignore_ascii_case(q))
            .ok_or_else(|| no_such_column(qualifier, name))?;
        return match tables[source].column_index(name) {
            Some(index) => Ok(Bound::Column(offset_of(tables, source) + index)),
            None if is_rowid_name(name) && tables[source].has_rowid() => Ok(Bound::Rowid(source)),
            None => Err(no_such_column(qualifier, name)),
        };
    }
    let mut found: Vec<(usize, usize)> = tables
        .iter()
        .enumerate()
        .filter_map(|(source, table)| table.column_index(name).map(|index| (source, index)))
        .collect();
    // A view, a subquery and a common table have no rowid.
    let mut with_rowid: Vec<usize> = (0..tables.len())
        .filter(|&source| tables[source].has_rowid())
        .collect();
    // Without a qualifier, the excluded row of an upsert loses to the table.
    if found.len() > 1 {
        found.retain(|(source, _)| !tables[*source].excluded);
    }
    if with_rowid.len() > 1 {
        with_rowid.retain(|source| !tables[*source].excluded);
    }
    match found.as_slice() {
        [(source, index)] => Ok(Bound::Column(offset_of(tables, *source) + index)),
        [] if is_rowid_name(name) && with_rowid.len() == 1 => Ok(Bound::Rowid(with_rowid[0])),
        [] if is_rowid_name(name) && with_rowid.len() > 1 => Err(ambiguous(name)),
        [] => Err(no_such_column(qualifier, name)),
        _ => Err(ambiguous(name)),
    }
}

/// The affinity of an expression: a column has one, other expressions do not.
pub(crate) fn affinity(bound: &Bound, tables: &[Table]) -> Option<Affinity> {
    match bound {
        Bound::Column(index) => {
            let column = column_at(tables, *index);
            (!column.no_affinity).then_some(column.affinity)
        }
        Bound::Rowid(_) => Some(Affinity::Integer),
        Bound::Cast(affinity, _) => Some(*affinity),
        Bound::Outer(_, affinity, _) | Bound::Subquery(Test::Scalar(affinity), _) => *affinity,
        _ => None,
    }
}

/// The name of a result column that is a column of the tables, as SQLite
/// gives it: the declared name of the column.
pub(crate) fn column_name(bound: &Bound, tables: &[Table]) -> Option<String> {
    match bound {
        Bound::Column(index) => Some(column_at(tables, *index).name.clone()),
        Bound::Rowid(source) => {
            let table = &tables[*source];
            Some(match table.rowid_alias {
                Some(alias) => table.columns[alias].name.clone(),
                None => "rowid".to_string(),
            })
        }
        Bound::Outer(_, _, name) => name.clone(),
        _ => None,
    }
}

/// The value of the expression for one row, or the error of a function.
///
/// A deep expression has one frame of this function for each level. So each
/// arm that has more than a call is a function of its own, and the frame of
/// this function stays small (see `depth`).
pub(crate) fn eval(bound: &Bound, row: &Row) -> Result<Value> {
    match bound {
        Bound::Literal(value) | Bound::Outer(value, _, _) | Bound::Folded(value, _) => {
            Ok(value.clone())
        }
        Bound::Subquery(test, select) => eval_subquery(test, select, row),
        Bound::Column(index) => Ok(row.values[*index].clone()),
        Bound::Rowid(source) => Ok(row.rowids[*source].map_or(Value::Null, Value::Integer)),
        Bound::Plus(inner) => eval(inner, row),
        Bound::Not(inner) => eval_not(inner, row),
        Bound::Compare(op, convert, left, right) => eval_compare(*op, *convert, left, right, row),
        // Both sides are evaluated, as before: no short-circuit.
        Bound::And(left, right) => eval_and(left, right, row),
        Bound::Or(left, right) => eval_or(left, right, row),
        Bound::Binary(op, left, right) => eval_binary(*op, left, right, row),
        Bound::Negate(inner) => eval_negate(inner, row),
        Bound::Cast(affinity, inner) => eval_cast(*affinity, inner, row),
        Bound::BitNot(inner) => eval_bit_not(inner, row),
        Bound::Pattern {
            op,
            negated,
            escape,
            value,
            pattern,
        } => eval_pattern(*op, *negated, *escape, value, pattern, row),
        // The executor replaces each aggregate by its result before this.
        Bound::Aggregate(_) => Ok(Value::Null),
        Bound::Between {
            negated,
            value,
            low,
            high,
        } => eval_between(*negated, value, low, high, row),
        Bound::IsTruth {
            negated,
            value,
            truth,
        } => eval_is_truth(*negated, value, *truth, row),
        Bound::InList(convert, negated, value, items) => {
            eval_in(*convert, *negated, value, items, row)
        }
        Bound::Case {
            base,
            branches,
            otherwise,
        } => eval_case(base.as_deref(), branches, otherwise.as_deref(), row),
        Bound::Function(name, args) => eval_function(name, args, row),
        Bound::Raise(action, message) => eval_raise(*action, message.as_deref(), row),
    }
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_not(inner: &Bound, row: &Row) -> Result<Value> {
    Ok(from_truth(truth(&eval(inner, row)?).map(|t| !t)))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_compare(
    op: CompareOp,
    convert: Conversion,
    left: &Bound,
    right: &Bound,
    row: &Row,
) -> Result<Value> {
    Ok(compare(op, eval(left, row)?, eval(right, row)?, convert))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_and(left: &Bound, right: &Bound, row: &Row) -> Result<Value> {
    Ok(from_truth(and(
        truth(&eval(left, row)?),
        truth(&eval(right, row)?),
    )))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_or(left: &Bound, right: &Bound, row: &Row) -> Result<Value> {
    Ok(from_truth(or(
        truth(&eval(left, row)?),
        truth(&eval(right, row)?),
    )))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_binary(op: BinaryOp, left: &Bound, right: &Bound, row: &Row) -> Result<Value> {
    Ok(arith(op, eval(left, row)?, eval(right, row)?))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_negate(inner: &Bound, row: &Row) -> Result<Value> {
    Ok(negate(eval(inner, row)?))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_cast(affinity: Affinity, inner: &Bound, row: &Row) -> Result<Value> {
    Ok(cast(eval(inner, row)?, affinity))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_bit_not(inner: &Bound, row: &Row) -> Result<Value> {
    Ok(bit_not(eval(inner, row)?))
}

#[inline(never)]
fn eval_pattern(
    op: PatternOp,
    negated: bool,
    escape: Escape,
    value: &Bound,
    pattern: &Bound,
    row: &Row,
) -> Result<Value> {
    Ok(pattern_value(
        op,
        negated,
        escape,
        &eval(value, row)?,
        &eval(pattern, row)?,
    ))
}

#[inline(never)]
fn eval_between(
    negated: bool,
    value: &Bound,
    low: &(Conversion, Box<Bound>),
    high: &(Conversion, Box<Bound>),
    row: &Row,
) -> Result<Value> {
    let value = eval(value, row)?;
    let least = against(CompareOp::Ge, &value, low, row)?;
    let most = against(CompareOp::Le, &value, high, row)?;
    let inside = and(least, most);
    Ok(from_truth(if negated {
        inside.map(|t| !t)
    } else {
        inside
    }))
}

#[cfg_attr(not(debug_assertions), inline(always))]
#[cfg_attr(debug_assertions, inline(never))]
fn eval_is_truth(negated: bool, value: &Bound, wanted: bool, row: &Row) -> Result<Value> {
    let is = truth(&eval(value, row)?) == Some(wanted);
    Ok(Value::Integer(i64::from(is != negated)))
}

#[inline(never)]
fn eval_function(name: &str, args: &[Bound], row: &Row) -> Result<Value> {
    if let Some(value) = eval_lazy(name, args, row)? {
        return Ok(value);
    }
    let values = args
        .iter()
        .map(|arg| eval(arg, row))
        .collect::<Result<Vec<_>>>()?;
    function::call(name, values)
}

#[inline(never)]
fn eval_raise(action: ConflictAction, message: Option<&Bound>, row: &Row) -> Result<Value> {
    // The message is text; a NULL message is empty.
    let text = match message {
        Some(message) => match cast(eval(message, row)?, Affinity::Text) {
            Value::Text(text) => text,
            _ => String::new(),
        },
        None => String::new(),
    };
    Err(raise_error(action, text))
}

/// Give what the test of a subquery gives for the row. A correlated
/// subquery runs for the row.
fn eval_subquery(test: &Test, select: &Select, row: &Row) -> Result<Value> {
    let firsts = |row: &Row| -> Result<Vec<Value>> {
        let run = row.inner.expect("a correlated subquery is in a SELECT");
        let result = run(select, row.rowids, row.values)?;
        let first = |values: Vec<Value>| values.into_iter().next().unwrap_or(Value::Null);
        Ok(result.rows.into_iter().map(first).collect())
    };
    match test {
        Test::Scalar(_) => Ok(firsts(row)?.into_iter().next().unwrap_or(Value::Null)),
        Test::Exists => Ok(Value::Integer(i64::from(!firsts(row)?.is_empty()))),
        Test::In(convert, negated, value, list) => {
            let values = match list {
                Some(list) => list.clone(),
                None => firsts(row)?,
            };
            let items: Vec<Bound> = values.into_iter().map(Bound::Literal).collect();
            eval_in(*convert, *negated, value, &items, row)
        }
    }
}

/// The comparison of `value` with a bound of `BETWEEN`.
pub(super) fn against(
    op: CompareOp,
    value: &Value,
    (convert, bound): &(Conversion, Box<Bound>),
    row: &Row,
) -> Result<Option<bool>> {
    Ok(truth(&compare(
        op,
        value.clone(),
        eval(bound, row)?,
        *convert,
    )))
}

/// `value [NOT] IN (items)`. The items are read in order, and the first
/// equal one decides. An item that is NULL, or a NULL value, makes a result
/// that is not true NULL. An empty list is false, even for a NULL value.
fn eval_in(
    convert: Conversion,
    negated: bool,
    value: &Bound,
    items: &[Bound],
    row: &Row,
) -> Result<Value> {
    let value = eval(value, row)?;
    let mut truth = Some(false);
    if !items.is_empty() {
        let mut unknown = value == Value::Null;
        for item in items {
            let item = eval(item, row)?;
            if item == Value::Null {
                unknown = true;
            } else if value != Value::Null
                && compare(CompareOp::Eq, value.clone(), item, convert) == Value::Integer(1)
            {
                truth = Some(true);
                break;
            }
        }
        if truth != Some(true) && unknown {
            truth = None;
        }
    }
    Ok(from_truth(if negated { truth.map(|t| !t) } else { truth }))
}

/// `CASE`: the first branch that is taken gives its result. Without a base a
/// branch is taken when its `WHEN` is true. With a base it is taken when the
/// base equals the `WHEN`. A branch after the taken one is not evaluated.
/// `coalesce`, `ifnull` and `iif` run an argument only when the arguments
/// before it do not decide the value, as in SQLite. Other functions give
/// `None`: they run all their arguments.
fn eval_lazy(name: &str, args: &[Bound], row: &Row) -> Result<Option<Value>> {
    match name {
        "coalesce" | "ifnull" => {
            for arg in args {
                let value = eval(arg, row)?;
                if value != Value::Null {
                    return Ok(Some(value));
                }
            }
            Ok(Some(Value::Null))
        }
        "iif" => {
            let (pairs, rest) = args.as_chunks::<2>();
            for [when, then] in pairs {
                if holds(when, row)? {
                    return eval(then, row).map(Some);
                }
            }
            match rest {
                [otherwise] => eval(otherwise, row).map(Some),
                _ => Ok(Some(Value::Null)),
            }
        }
        _ => Ok(None),
    }
}

fn eval_case(
    base: Option<&Bound>,
    branches: &[(Conversion, Bound, Bound)],
    otherwise: Option<&Bound>,
    row: &Row,
) -> Result<Value> {
    let base = match base {
        Some(base) => Some(eval(base, row)?),
        None => None,
    };
    for (convert, when, then) in branches {
        let taken = match &base {
            Some(base) => {
                let when = eval(when, row)?;
                compare(CompareOp::Eq, base.clone(), when, *convert) == Value::Integer(1)
            }
            None => holds(when, row)?,
        };
        if taken {
            return eval(then, row);
        }
    }
    match otherwise {
        Some(otherwise) => eval(otherwise, row),
        None => Ok(Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{ObjectKind, SchemaEntry};
    use crate::sql::{parse, ResultColumn, Statement};

    fn table(sql: &str) -> Table {
        named("t", sql)
    }

    fn named(name: &str, sql: &str) -> Table {
        let entry = SchemaEntry {
            rowid: 1,
            kind: ObjectKind::Table,
            name: name.into(),
            table_name: name.into(),
            root_page: 2,
            sql: Some(sql.into()),
        };
        Table::find(&[entry], name).unwrap()
    }

    fn expr(text: &str) -> Expr {
        let statements = parse(&format!("BEGIN; SELECT {text}")).unwrap();
        let columns = statements
            .into_iter()
            .flat_map(|statement| match statement {
                Statement::Select(select) => select.columns,
                _ => Vec::new(),
            });
        let exprs = columns.filter_map(|column| match column {
            ResultColumn::Expr { expr, .. } => Some(expr),
            ResultColumn::Star => None,
        });
        exprs.collect::<Vec<Expr>>().remove(0)
    }

    fn run(table: &Table, text: &str, values: &[Value]) -> Value {
        let bound = bind(&expr(text), std::slice::from_ref(table)).unwrap();
        eval(
            &bound,
            &Row {
                rowids: &[Some(9)],
                values,
                inner: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn names_bind_to_columns() {
        let t = table("CREATE TABLE t(a INTEGER, b TEXT, oid)");
        let values = [
            Value::Integer(1),
            Value::Text("x".into()),
            Value::Integer(5),
        ];
        assert_eq!(run(&t, "A", &values), Value::Integer(1));
        assert_eq!(run(&t, "T.b", &values), Value::Text("x".into()));
        assert_eq!(run(&t, "rowid", &values), Value::Integer(9));
        assert_eq!(run(&t, "_ROWID_", &values), Value::Integer(9));
        // A column with the name `oid` hides that name of the rowid.
        assert_eq!(run(&t, "oid", &values), Value::Integer(5));
        assert_eq!(run(&t, "7, *", &values), Value::Integer(7));
    }

    #[test]
    fn a_name_that_is_not_a_column_is_an_error() {
        let t = table("CREATE TABLE t(a)");
        let one = std::slice::from_ref(&t);
        let error = |text: &str, tables: &[Table]| bind(&expr(text), tables).unwrap_err();
        let sql = |m: &str| Error::Sql(m.into());
        assert_eq!(error("x", one), sql("no such column: x"));
        assert_eq!(error("t.x", one), sql("no such column: t.x"));
        assert_eq!(error("u.a", one), sql("no such column: u.a"));
        assert_eq!(error("a", &[]), sql("no such column: a"));
        assert_eq!(error("NOT x", one), sql("no such column: x"));
        assert_eq!(error("1 = x", one), sql("no such column: x"));
        assert_eq!(error("x = 1", one), sql("no such column: x"));
        assert_eq!(error("1 AND x", one), sql("no such column: x"));
        assert_eq!(error("x OR 1", one), sql("no such column: x"));
    }

    #[test]
    fn the_operators_give_one_zero_or_null() {
        let t = table("CREATE TABLE t(a INTEGER, b TEXT)");
        let values = [Value::Text("5".into()), Value::Integer(5)];
        let one = Value::Integer(1);
        let zero = Value::Integer(0);
        assert_eq!(run(&t, "b = '5'", &values), one);
        assert_eq!(run(&t, "a = 5", &values), one);
        assert_eq!(run(&t, "rowid = '9'", &values), one);
        assert_eq!(run(&t, "'5' = 5", &values), zero);
        assert_eq!(run(&t, "NOT 1", &values), zero);
        assert_eq!(run(&t, "NOT NULL", &values), Value::Null);
        assert_eq!(run(&t, "1 AND NULL", &values), Value::Null);
        assert_eq!(run(&t, "0 AND NULL", &values), zero);
        assert_eq!(run(&t, "NULL OR 1", &values), one);
        assert_eq!(run(&t, "NULL OR 0", &values), Value::Null);
        let no_table = bind(&expr("1 < 2"), &[]).unwrap();
        let row = Row {
            rowids: &[],
            values: &[],
            inner: None,
        };
        assert_eq!(eval(&no_table, &row).unwrap(), one);
    }

    #[test]
    fn cast_binds_and_runs() {
        let t = table("CREATE TABLE t(a)");
        let values = [Value::Integer(7)];
        assert_eq!(run(&t, "CAST(a AS TEXT)", &values), Value::Text("7".into()));
    }

    #[test]
    fn cast_gives_its_affinity_to_a_comparison() {
        let t = table("CREATE TABLE t(a)");
        let values = [Value::Integer(1)];
        assert_eq!(run(&t, "CAST(a AS TEXT) = '1'", &values), Value::Integer(1));
    }

    #[test]
    fn arithmetic_binds_and_runs() {
        let t = table("CREATE TABLE t(a INTEGER, b)");
        let values = [Value::Integer(6), Value::Text("4".into())];
        assert_eq!(run(&t, "a + b", &values), Value::Integer(10));
        assert_eq!(run(&t, "a * 2 - 1", &values), Value::Integer(11));
        assert_eq!(run(&t, "-a", &values), Value::Integer(-6));
        assert_eq!(run(&t, "-b", &values), Value::Integer(-4));
        assert_eq!(run(&t, "a / 4", &values), Value::Integer(1));
        assert_eq!(run(&t, "a % 4", &values), Value::Integer(2));
        let error = bind(&expr("1 + x"), std::slice::from_ref(&t)).unwrap_err();
        assert!(error.to_string().contains("no such column: x"), "{error}");
    }

    #[test]
    fn a_pattern_binds_and_runs() {
        let t = table("CREATE TABLE t(a TEXT)");
        let values = [Value::Text("xy".into())];
        assert_eq!(run(&t, "a LIKE 'x%'", &values), Value::Integer(1));
        assert_eq!(run(&t, "a NOT LIKE 'x%'", &values), Value::Integer(0));
        assert_eq!(run(&t, "a GLOB 'X*'", &values), Value::Integer(0));
        assert_eq!(
            run(&t, "a LIKE 'x%' ESCAPE 'q'", &values),
            Value::Integer(1)
        );
        assert_eq!(run(&t, "a LIKE NULL", &values), Value::Null);
        assert_eq!(run(&t, "a LIKE 'x' ESCAPE NULL", &values), Value::Null);
        let error = bind(&expr("a LIKE 'x' ESCAPE 'ab'"), std::slice::from_ref(&t)).unwrap_err();
        assert_eq!(
            error,
            Error::Sql("ESCAPE expression must be a single character".into())
        );
        let error = bind(&expr("a LIKE 'x' ESCAPE a"), std::slice::from_ref(&t)).unwrap_err();
        assert_eq!(
            error,
            Error::Unsupported("an ESCAPE that is not a constant".into())
        );
    }

    #[test]
    fn the_name_of_a_result_column() {
        let with_alias = table("CREATE TABLE t(Id INTEGER PRIMARY KEY, B)");
        let plain = table("CREATE TABLE t(Id, B)");
        let name = |table: &Table, text: &str| {
            let tables = std::slice::from_ref(table);
            column_name(&bind(&expr(text), tables).unwrap(), tables)
        };
        assert_eq!(name(&plain, "b"), Some("B".into()));
        assert_eq!(name(&plain, "oid"), Some("rowid".into()));
        assert_eq!(name(&with_alias, "rowid"), Some("Id".into()));
        assert_eq!(name(&plain, "b = 1"), None);
        assert_eq!(column_name(&Bound::Literal(Value::Null), &[]), None);
    }

    #[test]
    fn ambiguous_and_qualified_names() {
        let tables = [
            named("a", "CREATE TABLE a(id, n)"),
            named("b", "CREATE TABLE b(id, m)"),
        ];
        let bind_text = |text: &str| bind(&expr(text), &tables);
        let sql = |m: &str| Error::Sql(m.into());
        assert_eq!(
            bind_text("id").unwrap_err(),
            sql("ambiguous column name: id")
        );
        assert_eq!(bind_text("n").unwrap(), Bound::Column(1));
        assert_eq!(bind_text("m").unwrap(), Bound::Column(3));
        assert_eq!(bind_text("b.id").unwrap(), Bound::Column(2));
        assert_eq!(bind_text("A.ID").unwrap(), Bound::Column(0));
        assert_eq!(bind_text("z.id").unwrap_err(), sql("no such column: z.id"));
        assert_eq!(bind_text("a.m").unwrap_err(), sql("no such column: a.m"));
        assert_eq!(
            bind_text("rowid").unwrap_err(),
            sql("ambiguous column name: rowid")
        );
        assert_eq!(bind_text("b.rowid").unwrap(), Bound::Rowid(1));
        assert_eq!(bind_text("z").unwrap_err(), sql("no such column: z"));
    }

    #[test]
    fn excluded_loses_to_the_target_without_a_qualifier() {
        let target = table("CREATE TABLE t(a, b)");
        let excluded = Table {
            name: "excluded".into(),
            excluded: true,
            ..target.clone()
        };
        let tables = [target, excluded];
        let bind_text = |text: &str| bind(&expr(text), &tables);
        assert_eq!(bind_text("a").unwrap(), Bound::Column(0));
        assert_eq!(bind_text("t.b").unwrap(), Bound::Column(1));
        assert_eq!(bind_text("excluded.a").unwrap(), Bound::Column(2));
        assert_eq!(bind_text("EXCLUDED.b").unwrap(), Bound::Column(3));
        assert_eq!(bind_text("rowid").unwrap(), Bound::Rowid(0));
        assert_eq!(bind_text("excluded.rowid").unwrap(), Bound::Rowid(1));
        assert_eq!(
            bind_text("excluded.z").unwrap_err(),
            Error::Sql("no such column: excluded.z".into())
        );
    }

    #[test]
    fn a_join_row_has_one_rowid_for_each_source() {
        let rowid = eval(
            &Bound::Rowid(1),
            &Row {
                rowids: &[Some(7), Some(9)],
                values: &[],
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(rowid, Value::Integer(9));
        let row = Row {
            rowids: &[Some(1), Some(2)],
            values: &[Value::Null, Value::Null, Value::Null, Value::Integer(5)],
            inner: None,
        };
        assert_eq!(eval(&Bound::Column(3), &row).unwrap(), Value::Integer(5));
        // A source with no row in the join row (a left join found no match)
        // has a NULL rowid, and the rowid of the others is still set.
        let unmatched = Row {
            rowids: &[Some(1), None],
            values: &[],
            inner: None,
        };
        assert_eq!(eval(&Bound::Rowid(1), &unmatched).unwrap(), Value::Null);
        assert_eq!(
            eval(&Bound::Rowid(0), &unmatched).unwrap(),
            Value::Integer(1)
        );
    }

    #[test]
    fn eval_gives_the_value_in_a_result() {
        let t = table("CREATE TABLE t(a)");
        let bound = bind(&expr("1 + 2"), std::slice::from_ref(&t)).unwrap();
        let row = Row {
            rowids: &[Some(9)],
            values: &[],
            inner: None,
        };
        assert_eq!(eval(&bound, &row), Ok(Value::Integer(3)));
    }

    #[test]
    fn an_aggregate_is_an_error_unless_the_clause_allows_it() {
        let t = table("CREATE TABLE t(a)");
        let tables = std::slice::from_ref(&t);
        let misuse = |text: &str| Error::Sql(format!("misuse of aggregate function {text}()"));
        assert_eq!(
            bind(&expr("count(*)"), tables).unwrap_err(),
            misuse("count")
        );
        assert_eq!(
            bind(&expr("1 + sum(a)"), tables).unwrap_err(),
            misuse("sum")
        );
        // An aggregate that is not replaced by its result is NULL.
        let row = Row {
            rowids: &[],
            values: &[],
            inner: None,
        };
        assert_eq!(eval(&Bound::Aggregate(0), &row).unwrap(), Value::Null);
        let mut specs = Some(Vec::new());
        let bound = bind_with(&expr("max(a) + 1"), tables, &mut specs).unwrap();
        assert!(matches!(bound, Bound::Binary(_, _, _)));
        assert_eq!(specs.unwrap().len(), 1);
        let nested = bind_with(&expr("max(count(a))"), tables, &mut Some(Vec::new()));
        assert_eq!(nested.unwrap_err(), misuse("count"));
    }

    #[test]
    fn in_list_follows_the_null_rules() {
        let t = table("CREATE TABLE t(a INTEGER, b TEXT)");
        let values = [Value::Integer(5), Value::Text("5".into())];
        assert_eq!(run(&t, "a IN (1, 5)", &values), Value::Integer(1));
        assert_eq!(run(&t, "a IN (1, 2)", &values), Value::Integer(0));
        assert_eq!(run(&t, "a IN (1, NULL)", &values), Value::Null);
        assert_eq!(run(&t, "a IN (5, NULL)", &values), Value::Integer(1));
        assert_eq!(run(&t, "NULL IN (1)", &values), Value::Null);
        assert_eq!(run(&t, "NULL IN ()", &values), Value::Integer(0));
        assert_eq!(run(&t, "NULL NOT IN ()", &values), Value::Integer(1));
        assert_eq!(run(&t, "a NOT IN (1, NULL)", &values), Value::Null);
        assert_eq!(run(&t, "a NOT IN (1, 2)", &values), Value::Integer(1));
        assert_eq!(run(&t, "a NOT IN (5)", &values), Value::Integer(0));
        // The text affinity of `b` makes the 5 the text '5'.
        assert_eq!(run(&t, "b IN (5)", &values), Value::Integer(1));
        // Without a column on the left there is no affinity.
        assert_eq!(run(&t, "5 IN ('5')", &values), Value::Integer(0));
        let unknown = bind(&expr("a IN (x)"), std::slice::from_ref(&t));
        assert!(unknown
            .unwrap_err()
            .to_string()
            .contains("no such column: x"));
    }

    #[test]
    fn case_follows_the_rules() {
        let t = table("CREATE TABLE t(a INTEGER, b TEXT)");
        let values = [Value::Integer(5), Value::Text("5".into())];
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(
            run(&t, "CASE WHEN a = 5 THEN 'y' ELSE 'n' END", &values),
            text("y")
        );
        assert_eq!(
            run(&t, "CASE WHEN a = 6 THEN 'y' END", &values),
            Value::Null
        );
        assert_eq!(
            run(&t, "CASE WHEN NULL THEN 1 ELSE 2 END", &values),
            Value::Integer(2)
        );
        assert_eq!(
            run(&t, "CASE a WHEN 4 THEN 'x' WHEN 5 THEN 'y' END", &values),
            text("y")
        );
        assert_eq!(run(&t, "CASE b WHEN 5 THEN 'y' END", &values), text("y"));
        assert_eq!(
            run(&t, "CASE NULL WHEN NULL THEN 1 ELSE 2 END", &values),
            Value::Integer(2)
        );
        // The branch after the taken one is not evaluated.
        assert_eq!(
            run(&t, "CASE WHEN 1 THEN 7 WHEN 1/0 THEN 8 END", &values),
            Value::Integer(7)
        );
        for text in [
            "CASE WHEN x THEN 1 END",
            "CASE WHEN 1 THEN x END",
            "CASE WHEN 1 THEN 1 ELSE x END",
            "CASE x WHEN 1 THEN 1 END",
        ] {
            let error = bind(&expr(text), std::slice::from_ref(&t)).unwrap_err();
            assert!(error.to_string().contains("no such column: x"), "{text}");
        }
    }

    #[test]
    fn between_runs() {
        let t = table("CREATE TABLE t(a INTEGER)");
        let values = [Value::Integer(5)];
        assert_eq!(run(&t, "a BETWEEN 1 AND 5", &values), Value::Integer(1));
        assert_eq!(run(&t, "a NOT BETWEEN 1 AND 5", &values), Value::Integer(0));
        assert_eq!(run(&t, "a BETWEEN NULL AND 9", &values), Value::Null);
        assert_eq!(run(&t, "a BETWEEN 6 AND NULL", &values), Value::Integer(0));
        assert_eq!(run(&t, "a NOT BETWEEN NULL AND 9", &values), Value::Null);
    }

    #[test]
    fn an_aggregate_spec_keeps_distinct_and_separator() {
        let t = table("CREATE TABLE t(a)");
        let tables = std::slice::from_ref(&t);
        let mut specs = Some(Vec::new());
        bind_with(&expr("group_concat(a, ';')"), tables, &mut specs).unwrap();
        let specs = specs.unwrap();
        assert_eq!(
            specs[0].separator,
            Some(Bound::Literal(Value::Text(";".into())))
        );
        assert!(!specs[0].distinct);

        let mut specs = Some(Vec::new());
        bind_with(&expr("count(DISTINCT a)"), tables, &mut specs).unwrap();
        let specs = specs.unwrap();
        assert!(specs[0].distinct);
        assert_eq!(specs[0].separator, None);

        // The separator has no aggregate in it, as the argument has none.
        assert_eq!(
            bind_with(
                &expr("group_concat(a, max(a))"),
                tables,
                &mut Some(Vec::new())
            )
            .unwrap_err(),
            Error::Sql("misuse of aggregate function max()".into())
        );
    }

    #[test]
    fn a_function_call_binds_and_evaluates_its_arguments() {
        let t = table("CREATE TABLE t(a INTEGER)");
        let values = [Value::Integer(-4)];
        assert_eq!(run(&t, "ABS(a)", &values), Value::Integer(4));
        assert_eq!(run(&t, "coalesce(NULL, a)", &values), Value::Integer(-4));
        assert_eq!(
            run(&t, "typeof(a + 1)", &values),
            Value::Text("integer".into())
        );
        assert!(bind(&expr("abs(nope)"), std::slice::from_ref(&t)).is_err());
    }
}
