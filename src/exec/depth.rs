//! The limits of the depth of the run. The parser limits the depth of one
//! statement text (see `MAX_NESTING` and `MAX_HEIGHT` of the parser). A view
//! or a trigger is another text, so the parser cannot see a chain of them:
//! the executor counts the levels as it runs, and refuses a chain that is
//! too deep before it goes one level deeper. This keeps the stack of the
//! program small, for any chain, also after an error.

use crate::error::Error;
use crate::sql::{Expr, ResultColumn, Select};

/// The most queries that run one inside the other: a view, a common table,
/// a subquery in `FROM` and a subquery in an expression, in any mix. The
/// reference program has 999 at most. The value keeps the worst mix (all
/// trigger levels, then all query levels with the full sum of the heights
/// of the expressions, then the parser on the text of the last view, as deep
/// as it can go) inside a stack of 2 MiB in a release build and of 8 MiB in a
/// debug build. The measured use is about 1650 KiB and 6650 KiB, a margin of
/// 1.2: measure again before a change of a limit.
pub(super) const MAX_LEVELS: usize = 100;

/// The most triggers that run one inside the other. The reference program
/// has 1000.
pub(crate) const MAX_TRIGGER_LEVELS: usize = 100;

/// The largest sum of the heights of the expressions on the way down, from
/// the outer query to the inner one: the limit of one expression, as the
/// parser has it.
pub(super) const MAX_HEIGHT: usize = 500;

/// The error of a query that is too deep.
pub(super) fn too_deep() -> Error {
    Error::Sql("VIEWs and/or subqueries nested too deep".to_string())
}

/// The error of a trigger that is too deep.
pub(crate) fn triggers_too_deep() -> Error {
    Error::Sql("triggers nested too deep".to_string())
}

/// The error of an expression tree that is too tall.
pub(super) fn too_tall() -> Error {
    Error::Syntax(format!(
        "Expression tree is too large (maximum depth {MAX_HEIGHT})"
    ))
}

/// The largest number of nodes on a way from the top of an expression of
/// `select` to a subquery in it, with the node of the subquery. 0 when no
/// expression of `select` has a subquery. This is the part of the stack
/// that expressions use while the subquery runs. A subquery has its own
/// count.
pub(super) fn subquery_height(select: &Select) -> usize {
    let columns = select.columns.iter().filter_map(|column| match column {
        ResultColumn::Expr { expr, .. } => Some(expr),
        ResultColumn::Star => None,
    });
    let joins = select.from.iter().flat_map(|from| from.joins.iter());
    columns
        .chain(joins.filter_map(|join| join.on.as_ref()))
        .chain(&select.where_clause)
        .chain(&select.group_by)
        .chain(&select.having)
        .chain(select.order_by.iter().map(|term| &term.expr))
        .map(path)
        .max()
        .unwrap_or(0)
}

/// The number of nodes on the longest way from `expr` to a subquery, 0 for
/// no subquery. There is no `_` arm: a new kind of expression must be added
/// here.
fn path(expr: &Expr) -> usize {
    let boxed = |expr: &Option<Box<Expr>>| expr.as_deref().map_or(0, path);
    let below = |most: usize| if most == 0 { 0 } else { most + 1 };
    match expr {
        Expr::Literal(_) | Expr::Column { .. } | Expr::Outer { .. } => 0,
        Expr::Subquery(_) | Expr::Exists(_) => 1,
        Expr::InSelect { value, .. } => 1 + path(value),
        Expr::Inner { test, .. } => match test {
            crate::sql::SubqueryTest::In { value, .. } => 1 + path(value),
            _ => 1,
        },
        Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) | Expr::Plus(inner) => {
            below(path(inner))
        }
        Expr::Cast { value, .. } | Expr::IsTruth { value, .. } => below(path(value)),
        Expr::Compare(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Binary(_, left, right) => below(path(left).max(path(right))),
        Expr::Pattern {
            value,
            pattern,
            escape,
            ..
        } => below(path(value).max(path(pattern)).max(boxed(escape))),
        Expr::Aggregate { arg, separator, .. } => below(boxed(arg).max(boxed(separator))),
        Expr::Between {
            value, low, high, ..
        } => below(path(value).max(path(low)).max(path(high))),
        Expr::InList { value, list, .. } => {
            below(list.iter().map(path).fold(path(value), usize::max))
        }
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            let branches = branches
                .iter()
                .map(|(when, then)| path(when).max(path(then)))
                .max()
                .unwrap_or(0);
            below(boxed(base).max(branches).max(boxed(otherwise)))
        }
        Expr::Function { args, .. } => below(args.iter().map(path).max().unwrap_or(0)),
        Expr::Raise { message, .. } => below(boxed(message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::with::Context;
    use crate::sql::{parse_statement, ConflictAction, Statement, SubqueryTest};
    use crate::value::Value;

    /// The `SELECT` of `sql`, or `None` for another statement.
    fn select_of(sql: &str) -> Option<Select> {
        if let Some((Statement::Select(select), _)) = parse_statement(sql, 0).unwrap() {
            return Some(select);
        }
        None
    }

    /// The height of the way to a subquery in the expressions of `sql`.
    fn height(sql: &str) -> usize {
        subquery_height(&select_of(sql).unwrap())
    }

    fn subquery() -> Expr {
        Expr::Subquery(Box::new(select_of("SELECT 1").unwrap()))
    }

    #[test]
    fn only_a_select_is_a_select() {
        assert!(select_of("SELECT 1").is_some());
        assert!(select_of("DELETE FROM t").is_none());
        assert_eq!(height("SELECT * FROM t"), 0);
    }

    #[test]
    fn the_height_of_the_way_to_a_subquery_counts_its_nodes() {
        assert_eq!(height("SELECT 1"), 0);
        assert_eq!(height("SELECT a + 1 FROM t"), 0);
        assert_eq!(height("SELECT (SELECT 1)"), 1);
        assert_eq!(height("SELECT EXISTS (SELECT 1)"), 1);
        assert_eq!(height("SELECT 1 + (SELECT 1)"), 2);
        assert_eq!(height("SELECT (SELECT 1) + 1 + 1 + 1"), 4);
        assert_eq!(height("SELECT 1 + 1 + 1 + (SELECT 1)"), 2);
        assert_eq!(height("SELECT 1 + (1 + (1 + (SELECT 1)))"), 4);
        // The tallest way of the expressions of one query decides.
        assert_eq!(height("SELECT (SELECT 1), 1 + (SELECT 1)"), 2);
        assert_eq!(height("SELECT 1 FROM t WHERE (SELECT 1) AND 1"), 2);
        assert_eq!(height("SELECT 1 FROM t GROUP BY 1 + (SELECT 1)"), 2);
        assert_eq!(height("SELECT 1 FROM t GROUP BY 1 HAVING -(SELECT 1)"), 2);
        assert_eq!(height("SELECT 1 FROM t ORDER BY ~(SELECT 1)"), 2);
        assert_eq!(height("SELECT 1 FROM t JOIN u ON +(SELECT 1)"), 2);
        // A subquery of a subquery has its own height.
        assert_eq!(height("SELECT 1 + (SELECT 1 + (SELECT 1))"), 2);
    }

    #[test]
    fn the_height_counts_the_nodes_of_each_kind_of_expression() {
        let sql = |expr: &str| height(&format!("SELECT {expr}"));
        assert_eq!(sql("NOT (SELECT 1)"), 2);
        assert_eq!(sql("CAST((SELECT 1) AS TEXT)"), 2);
        assert_eq!(sql("(SELECT 1) IS TRUE"), 2);
        assert_eq!(sql("(SELECT 1) = 1"), 2);
        assert_eq!(sql("1 OR (SELECT 1)"), 2);
        assert_eq!(sql("1 + 1 * (SELECT 1)"), 3);
        assert_eq!(sql("'a' LIKE (SELECT 1)"), 2);
        assert_eq!(sql("'a' LIKE 'b' ESCAPE (SELECT 1)"), 2);
        assert_eq!(sql("1 BETWEEN 0 AND (SELECT 1)"), 2);
        assert_eq!(sql("1 IN (0, (SELECT 1))"), 2);
        assert_eq!(sql("(SELECT 1) IN (0, 1)"), 2);
        assert_eq!(sql("1 IN (SELECT 1)"), 1);
        assert_eq!(sql("(SELECT 1) IN (SELECT 1)"), 2);
        assert_eq!(sql("CASE (SELECT 1) WHEN 1 THEN 1 END"), 2);
        assert_eq!(sql("CASE WHEN 1 THEN (SELECT 1) END"), 2);
        assert_eq!(sql("CASE WHEN 1 THEN 1 ELSE (SELECT 1) END"), 2);
        assert_eq!(sql("CASE WHEN 1 THEN 1 END"), 0);
        assert_eq!(sql("abs((SELECT 1))"), 2);
        assert_eq!(sql("abs(1)"), 0);
        assert_eq!(sql("max((SELECT 1))"), 2);
        assert_eq!(sql("group_concat(1, (SELECT 1))"), 2);
        assert_eq!(sql("sum(1)"), 0);
    }

    #[test]
    fn the_executor_kinds_of_expression_have_a_height() {
        let outer = Expr::Outer {
            value: Value::Null,
            affinity: None,
            name: None,
        };
        assert_eq!(path(&outer), 0);
        let select = Box::new(select_of("SELECT 1").unwrap());
        for test in [
            SubqueryTest::Scalar,
            SubqueryTest::Exists,
            SubqueryTest::In {
                negated: false,
                value: Box::new(subquery()),
                list: None,
            },
        ] {
            let inner = Expr::Inner {
                test,
                affinity: None,
                select: select.clone(),
            };
            let wanted = if matches!(
                &inner,
                Expr::Inner {
                    test: SubqueryTest::In { .. },
                    ..
                }
            ) {
                2
            } else {
                1
            };
            assert_eq!(path(&inner), wanted);
        }
        let raise = Expr::Raise {
            action: ConflictAction::Abort,
            message: Some(Box::new(subquery())),
        };
        assert_eq!(path(&raise), 2);
        let ignore = Expr::Raise {
            action: ConflictAction::Ignore,
            message: None,
        };
        assert_eq!(path(&ignore), 0);
    }

    /// Run `count` levels one in the other. Gives the error that stops them.
    fn levels(cx: &mut Context, count: usize) -> Result<usize, Error> {
        if count == 0 {
            return Ok(0);
        }
        cx.level(|cx| levels(cx, count - 1))
            .map(|deeper| deeper + 1)
    }

    #[test]
    fn the_levels_stop_at_the_limit_and_the_count_goes_back() {
        let mut cx = Context::default();
        // The first query is no level: a level is a view, a common table, a
        // subquery in `FROM` or a subquery in an expression.
        assert_eq!(levels(&mut cx, MAX_LEVELS), Ok(MAX_LEVELS));
        assert_eq!(levels(&mut cx, MAX_LEVELS + 1), Err(too_deep()));
        // The count went back, also after the error.
        assert_eq!(levels(&mut cx, MAX_LEVELS), Ok(MAX_LEVELS));
        assert_eq!(
            too_deep().to_string(),
            "VIEWs and/or subqueries nested too deep"
        );
        assert_eq!(triggers_too_deep().to_string(), "triggers nested too deep");
    }

    /// Run `count` queries of `height` one in the other.
    fn heights(cx: &mut Context, count: usize, height: usize) -> Result<(), Error> {
        if count == 0 {
            return Ok(());
        }
        cx.tall(height, |cx| heights(cx, count - 1, height))
    }

    #[test]
    fn the_heights_stop_at_the_limit_and_the_sum_goes_back() {
        let mut cx = Context::default();
        assert_eq!(heights(&mut cx, 25, 20), Ok(()));
        assert_eq!(heights(&mut cx, 26, 20), Err(too_tall()));
        assert_eq!(heights(&mut cx, 1, MAX_HEIGHT), Ok(()));
        assert_eq!(heights(&mut cx, 1, MAX_HEIGHT + 1), Err(too_tall()));
        assert_eq!(heights(&mut cx, 25, 20), Ok(()));
        assert_eq!(
            too_tall().to_string(),
            "Expression tree is too large (maximum depth 500)"
        );
    }
}
