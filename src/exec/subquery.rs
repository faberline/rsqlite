//! Subqueries: each uncorrelated inner query runs once, before the outer
//! query. Its value replaces the subquery in a copy of the outer `Select`.

use super::select::{run_select_in, QueryResult};
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Affinity, Expr, OrderTerm, ResultColumn, Select};
use crate::storage::Pager;
use crate::value::Value;

/// A copy of `select` in which each `(SELECT ...)` and `EXISTS (SELECT ...)`
/// is replaced by its value. `tables` are the tables of the `FROM` of
/// `select`. `stack` holds the views that are running now (for a cycle).
pub(super) fn resolve_subqueries(
    pager: &mut Pager,
    select: &Select,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Select> {
    let mut out = select.clone();
    for column in &mut out.columns {
        if let ResultColumn::Expr { expr, .. } = column {
            resolve_in_place(pager, stack, tables, expr)?;
        }
    }
    if let Some(from) = &mut out.from {
        for join in &mut from.joins {
            if let Some(on) = &mut join.on {
                resolve_in_place(pager, stack, tables, on)?;
            }
        }
    }
    if let Some(expr) = &mut out.where_clause {
        resolve_in_place(pager, stack, tables, expr)?;
    }
    for expr in &mut out.group_by {
        resolve_term(pager, stack, tables, expr)?;
    }
    if let Some(expr) = &mut out.having {
        resolve_in_place(pager, stack, tables, expr)?;
    }
    for OrderTerm { expr, .. } in &mut out.order_by {
        resolve_term(pager, stack, tables, expr)?;
    }
    Ok(out)
}

fn resolve_in_place(
    pager: &mut Pager,
    stack: &mut Vec<String>,
    tables: &[Table],
    expr: &mut Expr,
) -> Result<()> {
    *expr = resolve_expr(pager, stack, tables, expr)?;
    Ok(())
}

/// A top-level term of `GROUP BY` or `ORDER BY`. An integer is the position
/// of a result column, so the value of a subquery that is an integer is
/// wrapped in a cast: it is a value, not a position.
fn resolve_term(
    pager: &mut Pager,
    stack: &mut Vec<String>,
    tables: &[Table],
    expr: &mut Expr,
) -> Result<()> {
    let is_subquery = matches!(expr, Expr::Subquery(_) | Expr::Exists(_));
    resolve_in_place(pager, stack, tables, expr)?;
    if is_subquery && matches!(expr, Expr::Literal(Value::Integer(_))) {
        let value = std::mem::replace(expr, Expr::Literal(Value::Null));
        *expr = Expr::Cast {
            value: Box::new(value),
            affinity: Affinity::Integer,
        };
    }
    Ok(())
}

/// The copy of `expr` in which each subquery is replaced by its value.
fn resolve_expr(
    pager: &mut Pager,
    stack: &mut Vec<String>,
    tables: &[Table],
    expr: &Expr,
) -> Result<Expr> {
    let mut resolve = |inner: &Expr| resolve_expr(pager, stack, tables, inner);
    Ok(match expr {
        Expr::Literal(_) | Expr::Column { .. } => expr.clone(),
        Expr::Subquery(select) => Expr::Literal(scalar(pager, stack, tables, select)?),
        Expr::Exists(select) => {
            let found = !run_inner(pager, stack, tables, select)?.rows.is_empty();
            Expr::Literal(Value::Integer(i64::from(found)))
        }
        Expr::Not(inner) => Expr::Not(Box::new(resolve(inner)?)),
        Expr::Compare(op, left, right) => {
            Expr::Compare(*op, Box::new(resolve(left)?), Box::new(resolve(right)?))
        }
        Expr::And(left, right) => Expr::And(Box::new(resolve(left)?), Box::new(resolve(right)?)),
        Expr::Or(left, right) => Expr::Or(Box::new(resolve(left)?), Box::new(resolve(right)?)),
        Expr::Binary(op, left, right) => {
            Expr::Binary(*op, Box::new(resolve(left)?), Box::new(resolve(right)?))
        }
        Expr::Negate(inner) => Expr::Negate(Box::new(resolve(inner)?)),
        Expr::BitNot(inner) => Expr::BitNot(Box::new(resolve(inner)?)),
        Expr::Cast { value, affinity } => Expr::Cast {
            value: Box::new(resolve(value)?),
            affinity: *affinity,
        },
        Expr::Pattern {
            op,
            negated,
            value,
            pattern,
            escape,
        } => Expr::Pattern {
            op: *op,
            negated: *negated,
            value: Box::new(resolve(value)?),
            pattern: Box::new(resolve(pattern)?),
            escape: escape
                .as_deref()
                .map(&mut resolve)
                .transpose()?
                .map(Box::new),
        },
        Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        } => Expr::Aggregate {
            func: *func,
            arg: arg.as_deref().map(&mut resolve).transpose()?.map(Box::new),
            distinct: *distinct,
            separator: separator
                .as_deref()
                .map(&mut resolve)
                .transpose()?
                .map(Box::new),
        },
        Expr::InList {
            negated,
            value,
            list,
        } => Expr::InList {
            negated: *negated,
            value: Box::new(resolve(value)?),
            list: list.iter().map(&mut resolve).collect::<Result<_>>()?,
        },
        Expr::Case {
            base,
            branches,
            otherwise,
        } => Expr::Case {
            base: base.as_deref().map(&mut resolve).transpose()?.map(Box::new),
            branches: branches
                .iter()
                .map(|(when, then)| Ok((resolve(when)?, resolve(then)?)))
                .collect::<Result<_>>()?,
            otherwise: otherwise
                .as_deref()
                .map(&mut resolve)
                .transpose()?
                .map(Box::new),
        },
        Expr::Function { name, args } => Expr::Function {
            name: name.clone(),
            args: args.iter().map(&mut resolve).collect::<Result<_>>()?,
        },
    })
}

/// The first column of the first row of `select`, or NULL for no row.
fn scalar(
    pager: &mut Pager,
    stack: &mut Vec<String>,
    tables: &[Table],
    select: &Select,
) -> Result<Value> {
    let result = run_inner(pager, stack, tables, select)?;
    if result.columns.len() != 1 {
        let message = format!(
            "sub-select returns {} columns - expected 1",
            result.columns.len()
        );
        return Err(Error::Sql(message));
    }
    let first = result.rows.into_iter().next();
    Ok(first
        .and_then(|row| row.into_iter().next())
        .unwrap_or(Value::Null))
}

/// Run an inner query. A name of a column of the outer query that the inner
/// query does not have is a correlated subquery, which is not supported. Any
/// other error is returned as it is.
fn run_inner(
    pager: &mut Pager,
    stack: &mut Vec<String>,
    tables: &[Table],
    select: &Select,
) -> Result<QueryResult> {
    run_select_in(pager, select, stack).map_err(|error| match error {
        Error::Sql(message) if correlated(&message, tables) => {
            Error::Unsupported("a correlated subquery".to_string())
        }
        other => other,
    })
}

/// True when `message` is `no such column: name` and `name` is a column of
/// the outer query.
fn correlated(message: &str, tables: &[Table]) -> bool {
    message
        .strip_prefix("no such column: ")
        .is_some_and(|name| outer_has_column(tables, name))
}

/// `name` is `x` or `q.x`: a column of one outer table, with the table name
/// (or alias) `q` in the second form.
fn outer_has_column(tables: &[Table], name: &str) -> bool {
    match name.split_once('.') {
        Some((qualifier, column)) => tables.iter().any(|table| {
            table.name.eq_ignore_ascii_case(qualifier) && table.column_index(column).is_some()
        }),
        None => tables
            .iter()
            .any(|table| table.column_index(name).is_some()),
    }
}
