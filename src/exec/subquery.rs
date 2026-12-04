//! Subqueries: each uncorrelated inner query runs once, before the outer query.
//!
//! The outer query gets a copy of its `SELECT` in which each subquery is a
//! literal of its value. The rest of the executor then runs that copy.

use super::select::{run_select_in, QueryResult};
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Affinity, Expr, ResultColumn, Select};
use crate::storage::Pager;
use crate::value::Value;

/// A copy of `select` in which each subquery is replaced by its value.
/// `tables` are the tables of the outer `FROM`: a name that one of them has
/// is a column of the outer query.
pub(super) fn resolve_subqueries(
    pager: &mut Pager,
    select: &Select,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Select> {
    let mut resolved = select.clone();
    for column in &mut resolved.columns {
        if let ResultColumn::Expr { expr, .. } = column {
            resolve_in_place(pager, expr, tables, stack)?;
        }
    }
    if let Some(from) = &mut resolved.from {
        for join in &mut from.joins {
            if let Some(on) = &mut join.on {
                resolve_in_place(pager, on, tables, stack)?;
            }
        }
    }
    if let Some(where_clause) = &mut resolved.where_clause {
        resolve_in_place(pager, where_clause, tables, stack)?;
    }
    for term in &mut resolved.group_by {
        resolve_term(pager, term, tables, stack)?;
    }
    if let Some(having) = &mut resolved.having {
        resolve_in_place(pager, having, tables, stack)?;
    }
    for term in &mut resolved.order_by {
        resolve_term(pager, &mut term.expr, tables, stack)?;
    }
    Ok(resolved)
}

fn resolve_in_place(
    pager: &mut Pager,
    expr: &mut Expr,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<()> {
    let resolved = resolve_expr(pager, expr, tables, stack)?;
    *expr = resolved;
    Ok(())
}

/// A top-level term of `GROUP BY` or `ORDER BY`. A bare integer there is the
/// position of a result column, but a subquery that gives an integer is a
/// value. So such a value is wrapped in a cast, which is not a position.
fn resolve_term(
    pager: &mut Pager,
    term: &mut Expr,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<()> {
    let was_subquery = matches!(term, Expr::Subquery(_));
    let resolved = resolve_expr(pager, term, tables, stack)?;
    *term = match resolved {
        Expr::Literal(value) if was_subquery && matches!(value, Value::Integer(_)) => Expr::Cast {
            value: Box::new(Expr::Literal(value)),
            affinity: Affinity::Integer,
        },
        other => other,
    };
    Ok(())
}

/// `expr` with each subquery replaced by its value.
fn resolve_expr(
    pager: &mut Pager,
    expr: &Expr,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Expr> {
    Ok(match expr {
        Expr::Subquery(inner) => Expr::Literal(scalar(pager, inner, tables, stack)?),
        Expr::Exists(inner) => {
            let found = !run_inner(pager, inner, tables, stack)?.rows.is_empty();
            Expr::Literal(Value::Integer(i64::from(found)))
        }
        Expr::InSelect {
            negated,
            value,
            select,
        } => {
            let result = run_inner(pager, select, tables, stack)?;
            if result.columns.len() != 1 {
                return Err(Error::Sql(format!(
                    "sub-select returns {} columns - expected 1",
                    result.columns.len()
                )));
            }
            let list = result
                .rows
                .into_iter()
                .map(|row| Expr::Literal(row.into_iter().next().unwrap_or(Value::Null)))
                .collect();
            Expr::InList {
                negated: *negated,
                value: boxed(pager, value, tables, stack)?,
                list,
            }
        }
        Expr::Literal(_) | Expr::Column { .. } => expr.clone(),
        Expr::Compare(op, left, right) => Expr::Compare(
            *op,
            operand(pager, left, tables, stack)?,
            operand(pager, right, tables, stack)?,
        ),
        Expr::Not(inner) => Expr::Not(boxed(pager, inner, tables, stack)?),
        Expr::And(left, right) => Expr::And(
            boxed(pager, left, tables, stack)?,
            boxed(pager, right, tables, stack)?,
        ),
        Expr::Or(left, right) => Expr::Or(
            boxed(pager, left, tables, stack)?,
            boxed(pager, right, tables, stack)?,
        ),
        Expr::Binary(op, left, right) => Expr::Binary(
            *op,
            boxed(pager, left, tables, stack)?,
            boxed(pager, right, tables, stack)?,
        ),
        Expr::Negate(inner) => Expr::Negate(boxed(pager, inner, tables, stack)?),
        Expr::BitNot(inner) => Expr::BitNot(boxed(pager, inner, tables, stack)?),
        Expr::Cast { value, affinity } => Expr::Cast {
            value: boxed(pager, value, tables, stack)?,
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
            value: boxed(pager, value, tables, stack)?,
            pattern: boxed(pager, pattern, tables, stack)?,
            escape: optional(pager, escape, tables, stack)?,
        },
        Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        } => Expr::Aggregate {
            func: *func,
            arg: optional(pager, arg, tables, stack)?,
            distinct: *distinct,
            separator: optional(pager, separator, tables, stack)?,
        },
        Expr::InList {
            negated,
            value,
            list,
        } => {
            let mut items = Vec::with_capacity(list.len());
            for item in list {
                items.push(resolve_expr(pager, item, tables, stack)?);
            }
            Expr::InList {
                negated: *negated,
                value: boxed(pager, value, tables, stack)?,
                list: items,
            }
        }
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            let mut resolved = Vec::with_capacity(branches.len());
            for (when, then) in branches {
                resolved.push((
                    resolve_expr(pager, when, tables, stack)?,
                    resolve_expr(pager, then, tables, stack)?,
                ));
            }
            Expr::Case {
                base: optional(pager, base, tables, stack)?,
                branches: resolved,
                otherwise: optional(pager, otherwise, tables, stack)?,
            }
        }
        Expr::Function { name, args } => {
            let mut resolved = Vec::with_capacity(args.len());
            for arg in args {
                resolved.push(resolve_expr(pager, arg, tables, stack)?);
            }
            Expr::Function {
                name: name.clone(),
                args: resolved,
            }
        }
    })
}

/// An operand of a comparison. A subquery there must give one column: its
/// row is a row value, which a comparison does not take.
fn operand(
    pager: &mut Pager,
    expr: &Expr,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Box<Expr>> {
    if let Expr::Subquery(inner) = expr {
        let result = run_inner(pager, inner, tables, stack)?;
        if result.columns.len() != 1 {
            return Err(Error::Sql("row value misused".to_string()));
        }
        return Ok(Box::new(Expr::Literal(first_value(result))));
    }
    boxed(pager, expr, tables, stack)
}

fn boxed(
    pager: &mut Pager,
    expr: &Expr,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Box<Expr>> {
    Ok(Box::new(resolve_expr(pager, expr, tables, stack)?))
}

fn optional(
    pager: &mut Pager,
    expr: &Option<Box<Expr>>,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Option<Box<Expr>>> {
    match expr {
        Some(inner) => Ok(Some(boxed(pager, inner, tables, stack)?)),
        None => Ok(None),
    }
}

/// The value of a subquery in an expression: the first column of the first
/// row, or NULL when there is no row.
fn scalar(
    pager: &mut Pager,
    inner: &Select,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<Value> {
    let result = run_inner(pager, inner, tables, stack)?;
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

/// Run an inner query. A `no such column` error that names a column of the
/// outer query is a correlated subquery, which is not supported. A name that
/// no query has keeps its plain error.
fn run_inner(
    pager: &mut Pager,
    inner: &Select,
    tables: &[Table],
    stack: &mut Vec<String>,
) -> Result<QueryResult> {
    let result = run_select_in(pager, inner, stack);
    let correlated = match &result {
        Err(Error::Sql(message)) => message
            .strip_prefix("no such column: ")
            .is_some_and(|name| outer_has_column(tables, name)),
        _ => false,
    };
    if correlated {
        return Err(Error::Unsupported("a correlated subquery".to_string()));
    }
    result
}

/// Whether the outer query has the column `name`, or `table.column`.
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

#[cfg(test)]
mod tests {
    use crate::value::Value;
    use crate::{Database, Error, MemStorage};

    fn database(setup: &str) -> Database {
        let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
        db.query(setup).unwrap();
        db
    }

    fn sql_error(db: &mut Database, sql: &str) -> String {
        db.query(sql).unwrap_err().to_string()
    }

    #[test]
    fn each_subquery_is_replaced_by_its_value() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3);");
        let rows = db
            .query("SELECT (SELECT max(a) FROM t), EXISTS (SELECT 1 FROM t WHERE a > 100) FROM t LIMIT 1")
            .unwrap()
            .rows;
        assert_eq!(rows, vec![vec![Value::Integer(3), Value::Integer(0)]]);
    }

    #[test]
    fn a_bare_integer_subquery_in_order_by_is_a_value_not_a_position() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (2), (1);");
        let rows = db
            .query("SELECT a FROM t ORDER BY (SELECT 2), a")
            .unwrap()
            .rows;
        assert_eq!(rows, vec![vec![Value::Integer(1)], vec![Value::Integer(2)]]);
    }

    #[test]
    fn two_columns_is_an_error() {
        let mut db = database("CREATE TABLE t(a)");
        assert_eq!(
            sql_error(&mut db, "SELECT (SELECT 1, 2)"),
            "sub-select returns 2 columns - expected 1"
        );
    }

    #[test]
    fn a_comparison_with_two_columns_is_a_row_value_error() {
        let mut db = database("CREATE TABLE t(a)");
        assert_eq!(
            sql_error(&mut db, "SELECT (SELECT 1, 2) = 1"),
            "row value misused"
        );
    }

    #[test]
    fn a_correlated_subquery_is_unsupported_and_a_wrong_name_is_not() {
        let mut db = database("CREATE TABLE t(a); CREATE TABLE u(b);");
        let error = db
            .query("SELECT (SELECT b FROM u WHERE b = a) FROM t")
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Unsupported(ref message) if message == "a correlated subquery"
        ));
        assert_eq!(
            sql_error(&mut db, "SELECT (SELECT b FROM u WHERE b = zzz) FROM t"),
            "no such column: zzz"
        );
    }

    #[test]
    fn in_select_is_a_list_of_the_inner_rows() {
        let mut db = database(
            "CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (NULL); CREATE TABLE e(n);",
        );
        let one = |db: &mut Database, sql: &str| db.query(sql).unwrap().rows;
        assert_eq!(
            one(
                &mut db,
                "SELECT 2 IN (SELECT a FROM t), 2 NOT IN (SELECT a FROM t)"
            ),
            vec![vec![Value::Integer(1), Value::Integer(0)]]
        );
        assert_eq!(
            one(
                &mut db,
                "SELECT 5 IN (SELECT a FROM t), 5 NOT IN (SELECT a FROM t)"
            ),
            vec![vec![Value::Null, Value::Null]]
        );
        assert_eq!(
            one(
                &mut db,
                "SELECT NULL IN (SELECT n FROM e), NULL NOT IN (SELECT n FROM e)"
            ),
            vec![vec![Value::Integer(0), Value::Integer(1)]]
        );
        assert_eq!(
            one(
                &mut db,
                "SELECT a FROM t WHERE a IN (SELECT a FROM t ORDER BY a DESC LIMIT 1)"
            ),
            vec![vec![Value::Integer(2)]]
        );
        assert_eq!(
            sql_error(&mut db, "SELECT 1 IN (SELECT 1, 2)"),
            "sub-select returns 2 columns - expected 1"
        );
        let error = db
            .query("SELECT 1 IN (SELECT n FROM e WHERE n = a) FROM t")
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Unsupported(ref message) if message == "a correlated subquery"
        ));
    }

    #[test]
    fn a_subquery_in_from_is_a_table_of_its_rows() {
        let mut db = database(
            "CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z'); CREATE TABLE e(n);",
        );
        let rows = |db: &mut Database, sql: &str| db.query(sql).unwrap().rows;
        let ints = |values: &[i64]| -> Vec<Vec<Value>> {
            values.iter().map(|v| vec![Value::Integer(*v)]).collect()
        };
        assert_eq!(
            rows(&mut db, "SELECT a FROM (SELECT a FROM t) s ORDER BY a"),
            ints(&[1, 2, 3])
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT s.c FROM (SELECT a AS c FROM t ORDER BY a DESC LIMIT 2) AS s ORDER BY c"
            ),
            ints(&[2, 3])
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT x.a FROM t JOIN (SELECT max(a) AS a FROM t) x ON t.a = x.a"
            ),
            ints(&[3])
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT count(*) FROM (SELECT a FROM (SELECT a FROM t WHERE a > 1))"
            ),
            ints(&[2])
        );
        assert_eq!(
            rows(&mut db, "SELECT n FROM (SELECT n FROM e)"),
            Vec::<Vec<Value>>::new()
        );
        let both = db
            .query("SELECT * FROM (SELECT a, b FROM t WHERE a = 1)")
            .unwrap();
        assert_eq!(both.columns, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            both.rows,
            vec![vec![Value::Integer(1), Value::Text("x".into())]]
        );
        assert_eq!(
            sql_error(&mut db, "SELECT x FROM (SELECT a FROM t) s"),
            "no such column: x"
        );
        assert_eq!(
            sql_error(&mut db, "SELECT q.a FROM (SELECT a FROM t)"),
            "no such column: q.a"
        );
    }

    #[test]
    fn a_one_column_subquery_is_a_comparison_value() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (5);");
        let rows = db
            .query("SELECT a FROM t WHERE a = (SELECT max(a) FROM t)")
            .unwrap()
            .rows;
        assert_eq!(rows, vec![vec![Value::Integer(5)]]);
    }

    #[test]
    fn a_qualified_outer_name_is_correlated() {
        let mut db = database("CREATE TABLE t(a); CREATE TABLE u(b);");
        let error = db
            .query("SELECT (SELECT b FROM u WHERE b = t.a) FROM t")
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Unsupported(ref message) if message == "a correlated subquery"
        ));
    }

    #[test]
    fn a_subquery_in_update_is_unsupported() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (5);");
        assert_eq!(
            sql_error(&mut db, "UPDATE t SET a = (SELECT 1)"),
            "unsupported: a subquery in this place"
        );
    }

    #[test]
    fn a_query_without_a_subquery_is_unchanged() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (5);");
        let rows = db.query("SELECT a + 1 FROM t").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(6)]]);
    }
}
