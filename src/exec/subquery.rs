//! Subqueries: each uncorrelated inner query runs once, before the outer query.
//!
//! The value of a subquery becomes a literal in a copy of the outer `Select`.
//! Expression binding has no pager, so a query cannot run inside `eval`.

use super::select::{run_select_in, QueryResult};
use super::table::Table;
use crate::error::{Error, Result};
use crate::schema::read_schema;
use crate::sql::{Affinity, Expr, ResultColumn, Select};
use crate::storage::Pager;
use crate::value::Value;

/// `select` with each subquery in it replaced by its value. `stack` is the
/// list of views that run now, as in `run_select_in`.
pub(super) fn resolve_subqueries(
    pager: &mut Pager,
    select: &Select,
    stack: &mut Vec<String>,
) -> Result<Select> {
    let mut resolved = select.clone();
    for column in &mut resolved.columns {
        if let ResultColumn::Expr { expr, .. } = column {
            *expr = resolve_expr(pager, expr, select, stack)?;
        }
    }
    if let Some(from) = &mut resolved.from {
        for join in &mut from.joins {
            resolve_option(pager, &mut join.on, select, stack)?;
        }
    }
    resolve_option(pager, &mut resolved.where_clause, select, stack)?;
    for (slot, original) in resolved.group_by.iter_mut().zip(&select.group_by) {
        let value = resolve_expr(pager, original, select, stack)?;
        *slot = as_value_term(original, value);
    }
    resolve_option(pager, &mut resolved.having, select, stack)?;
    for (term, original) in resolved.order_by.iter_mut().zip(&select.order_by) {
        let value = resolve_expr(pager, &original.expr, select, stack)?;
        term.expr = as_value_term(&original.expr, value);
    }
    Ok(resolved)
}

/// A subquery in `GROUP BY` or `ORDER BY` is a value. A literal integer there
/// is the position of a result column, so the value is wrapped in a cast.
fn as_value_term(original: &Expr, resolved: Expr) -> Expr {
    match (original, &resolved) {
        (Expr::Subquery(_) | Expr::Exists(_), Expr::Literal(Value::Integer(_))) => Expr::Cast {
            value: Box::new(resolved),
            affinity: Affinity::Integer,
        },
        _ => resolved,
    }
}

fn resolve_option(
    pager: &mut Pager,
    slot: &mut Option<Expr>,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<()> {
    if let Some(expr) = slot {
        *expr = resolve_expr(pager, expr, outer, stack)?;
    }
    Ok(())
}

fn resolve_boxed(
    pager: &mut Pager,
    expr: &Expr,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<Box<Expr>> {
    Ok(Box::new(resolve_expr(pager, expr, outer, stack)?))
}

/// The copy of `expr` with each subquery replaced by its value. `outer` is
/// the select that holds `expr`: a name that the inner query lacks and the
/// outer query has makes the inner query correlated.
fn resolve_expr(
    pager: &mut Pager,
    expr: &Expr,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<Expr> {
    Ok(match expr {
        Expr::Subquery(inner) => Expr::Literal(scalar(pager, inner, outer, stack)?),
        Expr::Exists(inner) => {
            let found = !run_inner(pager, inner, outer, stack)?.rows.is_empty();
            Expr::Literal(Value::Integer(i64::from(found)))
        }
        Expr::Literal(_) | Expr::Column { .. } => expr.clone(),
        Expr::Not(inner) => Expr::Not(resolve_boxed(pager, inner, outer, stack)?),
        Expr::Compare(op, left, right) => Expr::Compare(
            *op,
            Box::new(compare_operand(pager, left, outer, stack)?),
            Box::new(compare_operand(pager, right, outer, stack)?),
        ),
        Expr::And(left, right) => Expr::And(
            resolve_boxed(pager, left, outer, stack)?,
            resolve_boxed(pager, right, outer, stack)?,
        ),
        Expr::Or(left, right) => Expr::Or(
            resolve_boxed(pager, left, outer, stack)?,
            resolve_boxed(pager, right, outer, stack)?,
        ),
        Expr::Binary(op, left, right) => Expr::Binary(
            *op,
            resolve_boxed(pager, left, outer, stack)?,
            resolve_boxed(pager, right, outer, stack)?,
        ),
        Expr::Negate(inner) => Expr::Negate(resolve_boxed(pager, inner, outer, stack)?),
        Expr::BitNot(inner) => Expr::BitNot(resolve_boxed(pager, inner, outer, stack)?),
        Expr::Cast { value, affinity } => Expr::Cast {
            value: resolve_boxed(pager, value, outer, stack)?,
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
            value: resolve_boxed(pager, value, outer, stack)?,
            pattern: resolve_boxed(pager, pattern, outer, stack)?,
            escape: match escape {
                Some(escape) => Some(resolve_boxed(pager, escape, outer, stack)?),
                None => None,
            },
        },
        Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        } => Expr::Aggregate {
            func: *func,
            arg: match arg {
                Some(arg) => Some(resolve_boxed(pager, arg, outer, stack)?),
                None => None,
            },
            distinct: *distinct,
            separator: match separator {
                Some(separator) => Some(resolve_boxed(pager, separator, outer, stack)?),
                None => None,
            },
        },
        Expr::InList {
            negated,
            value,
            list,
        } => Expr::InList {
            negated: *negated,
            value: resolve_boxed(pager, value, outer, stack)?,
            list: list
                .iter()
                .map(|item| resolve_expr(pager, item, outer, stack))
                .collect::<Result<Vec<_>>>()?,
        },
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            let base = match base {
                Some(base) => Some(resolve_boxed(pager, base, outer, stack)?),
                None => None,
            };
            let mut resolved_branches = Vec::with_capacity(branches.len());
            for (when, then) in branches {
                resolved_branches.push((
                    resolve_expr(pager, when, outer, stack)?,
                    resolve_expr(pager, then, outer, stack)?,
                ));
            }
            let otherwise = match otherwise {
                Some(otherwise) => Some(resolve_boxed(pager, otherwise, outer, stack)?),
                None => None,
            };
            Expr::Case {
                base,
                branches: resolved_branches,
                otherwise,
            }
        }
        Expr::Function { name, args } => Expr::Function {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| resolve_expr(pager, arg, outer, stack))
                .collect::<Result<Vec<_>>>()?,
        },
    })
}

/// An operand of a comparison. A subquery with more than one column is a row
/// value there, and SQLite refuses it with its own message.
fn compare_operand(
    pager: &mut Pager,
    expr: &Expr,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<Expr> {
    match expr {
        Expr::Subquery(inner) => {
            let result = run_inner(pager, inner, outer, stack)?;
            if result.columns.len() != 1 {
                return Err(Error::Sql("row value misused".into()));
            }
            Ok(Expr::Literal(first_value(result)))
        }
        _ => resolve_expr(pager, expr, outer, stack),
    }
}

/// The value of a scalar subquery: its first column of its first row.
fn scalar(
    pager: &mut Pager,
    inner: &Select,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<Value> {
    let result = run_inner(pager, inner, outer, stack)?;
    if result.columns.len() != 1 {
        return Err(Error::Sql(format!(
            "sub-select returns {} columns - expected 1",
            result.columns.len()
        )));
    }
    Ok(first_value(result))
}

fn first_value(result: QueryResult) -> Value {
    result
        .rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next())
        .unwrap_or(Value::Null)
}

/// Run an inner query. A name that only the outer query has makes the inner
/// query correlated, which is not supported. Any other error stays as it is.
fn run_inner(
    pager: &mut Pager,
    inner: &Select,
    outer: &Select,
    stack: &mut Vec<String>,
) -> Result<QueryResult> {
    match run_select_in(pager, inner, stack) {
        Err(Error::Sql(message)) => {
            if let Some(name) = message.strip_prefix("no such column: ") {
                if outer_has_column(pager, outer, name)? {
                    return Err(Error::Unsupported("a correlated subquery".into()));
                }
            }
            Err(Error::Sql(message))
        }
        other => other,
    }
}

/// True when a table of the `FROM` of `outer` has the column `name`. The name
/// is `column` or `qualifier.column`.
fn outer_has_column(pager: &mut Pager, outer: &Select, name: &str) -> Result<bool> {
    let Some(from) = &outer.from else {
        return Ok(false);
    };
    let (qualifier, column) = match name.split_once('.') {
        Some((qualifier, column)) => (Some(qualifier), column),
        None => (None, name),
    };
    let schema = read_schema(pager)?;
    let refs = std::iter::once(&from.first).chain(from.joins.iter().map(|join| &join.table));
    Ok(refs.into_iter().any(|table_ref| {
        // A view or a missing table has no columns here; the outer query
        // reports its own error for it.
        let Ok(table) = Table::find(&schema, &table_ref.name) else {
            return false;
        };
        let visible = table_ref.alias.as_deref().unwrap_or(&table_ref.name);
        qualifier.is_none_or(|q| visible.eq_ignore_ascii_case(q))
            && table.column_index(column).is_some()
    }))
}
