//! Subqueries. Before a `SELECT` runs, each of its subqueries runs once,
//! with NULLs for the row of the `SELECT`. A subquery that reads no column
//! of that row is uncorrelated: the `SELECT` gets a copy of itself in which
//! the subquery is a literal of its value. Each other subquery is
//! correlated: it stays, and it runs again for each row.
//!
//! In the copy, a name that no table of the `SELECT` has, but a table of an
//! outer query has, is the value of that column in the current row of the
//! outer query. The innermost query that has the name wins.

use super::depth::subquery_height;
use super::expr::{has_column, outer_column, Outer};
use super::select::{alias_expr, run_select_typed, QueryResult};
use super::table::Table;
use super::trigger::take_raised;
use super::with::Context;
use crate::error::{Error, Result};
use crate::sql::{
    Affinity, AggregateFunc, CompareOp, Expr, PatternOp, Query, ResultColumn, Select, SubqueryTest,
};
use crate::storage::Pager;
use crate::value::Value;
use std::cell::Cell;

/// A copy of `select` in which each uncorrelated subquery is replaced by its
/// value, and each name of a column of an outer query by its value.
/// `tables` are the tables of the `FROM` of `select`, and `outer` is the
/// current row of the query outside it, if any.
pub(super) fn resolve_subqueries(
    pager: &mut Pager,
    select: &Select,
    tables: &[Table],
    outer: Option<&Outer>,
    cx: &mut Context,
) -> Result<Select> {
    let mut resolver = Resolver {
        pager,
        select,
        tables,
        outer,
        cx,
        aliases: false,
        own: 0,
        outside: 0,
        height: None,
    };
    let mut resolved = select.clone();
    for column in &mut resolved.columns {
        if let ResultColumn::Expr { expr, .. } = column {
            resolver.in_place(expr)?;
        }
    }
    if let Some(from) = &mut resolved.from {
        for join in &mut from.joins {
            if let Some(on) = &mut join.on {
                resolver.in_place(on)?;
            }
        }
    }
    if let Some(where_clause) = &mut resolved.where_clause {
        resolver.in_place(where_clause)?;
    }
    // A name in these clauses can be the alias of a result column.
    resolver.aliases = true;
    for term in &mut resolved.group_by {
        resolver.in_place(term)?;
    }
    if let Some(having) = &mut resolved.having {
        resolver.in_place(having)?;
    }
    for term in &mut resolved.order_by {
        resolver.in_place(&mut term.expr)?;
    }
    Ok(resolved)
}

struct Resolver<'a> {
    pager: &'a mut Pager,
    select: &'a Select,
    tables: &'a [Table],
    outer: Option<&'a Outer<'a>>,
    cx: &'a mut Context,
    /// Whether a name can be the alias of a result column.
    aliases: bool,
    /// How many names so far are columns of `tables`.
    own: usize,
    /// How many names so far are columns of an outer query.
    outside: usize,
    /// The height of the way to a subquery in the expressions of `select`,
    /// when it is known.
    height: Option<usize>,
}

impl Resolver<'_> {
    fn in_place(&mut self, expr: &mut Expr) -> Result<()> {
        *expr = self.expr(expr)?;
        Ok(())
    }

    /// Run a subquery once, with NULLs for the row of this query. Also
    /// gives the affinity of its first result column, and whether the
    /// subquery read a column of that row.
    fn probe(&mut self, inner: &Select) -> Result<Probe> {
        let used = Cell::new(false);
        let width = self.tables.iter().map(|table| table.columns.len()).sum();
        let values = vec![Value::Null; width];
        let rowids = vec![None; self.tables.len()];
        let frame = Outer {
            tables: self.tables,
            rowids: &rowids,
            values: &values,
            used: &used,
            parent: self.outer,
        };
        let height = *self
            .height
            .get_or_insert_with(|| subquery_height(self.select));
        let pager = &mut *self.pager;
        let ran = self.cx.tall(height, |cx| {
            cx.level(|cx| run_select_typed(pager, inner, cx, Some(&frame)))
        });
        let (result, types) = match ran {
            // A `RAISE` in the subquery: SQLite runs a subquery only when
            // its value is needed, so it runs again for each row that needs
            // it.
            Err(_) if take_raised().is_some() => {
                let columns = vec![String::new(); inner.columns.len()];
                let rows = Vec::new();
                let result = QueryResult { columns, rows };
                return Ok(Probe {
                    result,
                    affinity: None,
                    correlated: true,
                });
            }
            outcome => outcome?,
        };
        Ok(Probe {
            affinity: types.first().and_then(|column| column.affinity),
            result,
            correlated: used.get(),
        })
    }

    /// A subquery as a value: its first value, or the subquery itself when
    /// it is correlated.
    fn scalar(&mut self, inner: &Select, probe: Probe) -> Expr {
        match (probe.correlated, probe.affinity) {
            (true, affinity) => Expr::Inner {
                test: SubqueryTest::Scalar,
                affinity,
                select: Box::new(inner.clone()),
            },
            (false, Some(affinity)) => Expr::Outer {
                value: first_value(probe.result),
                affinity: Some(affinity),
                name: None,
            },
            // A `+` keeps the value from being a number of the text, which
            // `AND`, `OR` and a position in `ORDER BY` read.
            (false, None) => Expr::Plus(Box::new(Expr::Literal(first_value(probe.result)))),
        }
    }

    /// A name: a column of this query stays. A column of an outer query is
    /// its value. Other names stay, and binding gives their error.
    fn column(&mut self, expr: &Expr, qualifier: &Option<String>, name: &str) -> Result<Expr> {
        if self.outer.is_none() || has_column(qualifier, name, self.tables)? {
            self.own += 1;
            return Ok(expr.clone());
        }
        if self.aliases && qualifier.is_none() && alias_expr(name, self.select).is_some() {
            return Ok(expr.clone());
        }
        match outer_column(qualifier, name, self.outer)? {
            Some(value) => {
                self.outside += 1;
                Ok(value)
            }
            None => Ok(expr.clone()),
        }
    }

    /// `expr` with each subquery and each name of an outer query resolved.
    ///
    /// A deep expression has one frame of this function for each level. So
    /// each arm that has more than a call is a method of its own, and the
    /// frame of this function stays small (see `depth`).
    fn expr(&mut self, expr: &Expr) -> Result<Expr> {
        match expr {
            Expr::Subquery(inner) => self.subquery(inner),
            Expr::Exists(inner) => self.exists(inner),
            Expr::InSelect {
                negated,
                value,
                select,
            } => self.in_select(*negated, value, select),
            Expr::Column { table, name } => self.column(expr, table, name),
            Expr::Literal(_) | Expr::Outer { .. } | Expr::Inner { .. } => Ok(expr.clone()),
            Expr::Compare(op, left, right) => self.compare(*op, left, right),
            Expr::Not(inner) => self.unary(inner, Expr::Not),
            Expr::And(left, right) => self.pair(left, right, Expr::And),
            Expr::Or(left, right) => self.pair(left, right, Expr::Or),
            Expr::Binary(op, left, right) => {
                let op = *op;
                self.pair(left, right, move |left, right| {
                    Expr::Binary(op, left, right)
                })
            }
            Expr::Negate(inner) => self.unary(inner, Expr::Negate),
            Expr::BitNot(inner) => self.unary(inner, Expr::BitNot),
            Expr::Plus(inner) => self.unary(inner, Expr::Plus),
            Expr::Cast { value, affinity } => {
                let affinity = *affinity;
                self.unary(value, move |value| Expr::Cast { value, affinity })
            }
            Expr::Pattern {
                op,
                negated,
                value,
                pattern,
                escape,
            } => self.pattern(*op, *negated, value, pattern, escape),
            Expr::Aggregate {
                func,
                arg,
                distinct,
                separator,
            } => self.aggregate(*func, arg, *distinct, separator),
            Expr::Between {
                negated,
                value,
                low,
                high,
            } => self.between(*negated, value, low, high),
            Expr::IsTruth {
                negated,
                value,
                truth,
            } => {
                let (negated, truth) = (*negated, *truth);
                self.unary(value, move |value| Expr::IsTruth {
                    negated,
                    value,
                    truth,
                })
            }
            Expr::InList {
                negated,
                value,
                list,
            } => self.in_list(*negated, value, list),
            Expr::Case {
                base,
                branches,
                otherwise,
            } => self.case(base, branches, otherwise),
            Expr::Raise { action, message } => {
                let message = self.optional(message)?;
                Ok(Expr::Raise {
                    action: *action,
                    message,
                })
            }
            Expr::Function { name, args } => self.function(name, args),
        }
    }

    #[inline(never)]
    fn unary(&mut self, inner: &Expr, make: impl FnOnce(Box<Expr>) -> Expr) -> Result<Expr> {
        Ok(make(self.boxed(inner)?))
    }

    #[inline(never)]
    fn pair(
        &mut self,
        left: &Expr,
        right: &Expr,
        make: impl FnOnce(Box<Expr>, Box<Expr>) -> Expr,
    ) -> Result<Expr> {
        let left = self.boxed(left)?;
        let right = self.boxed(right)?;
        Ok(make(left, right))
    }

    #[inline(never)]
    fn compare(&mut self, op: CompareOp, left: &Expr, right: &Expr) -> Result<Expr> {
        Ok(Expr::Compare(op, self.operand(left)?, self.operand(right)?))
    }

    #[inline(never)]
    fn subquery(&mut self, inner: &Select) -> Result<Expr> {
        let probe = self.probe(inner)?;
        one_column(&probe.result)?;
        Ok(self.scalar(inner, probe))
    }

    #[inline(never)]
    fn exists(&mut self, inner: &Select) -> Result<Expr> {
        refuse_unread_raise(inner)?;
        let inner = &exists_select(inner);
        let probe = self.probe(inner)?;
        Ok(match probe.correlated {
            true => Expr::Inner {
                test: SubqueryTest::Exists,
                affinity: None,
                select: inner.clone(),
            },
            false => {
                let found = !probe.result.rows.is_empty();
                let found = Expr::Literal(Value::Integer(i64::from(found)));
                Expr::Plus(Box::new(found))
            }
        })
    }

    #[inline(never)]
    fn in_select(&mut self, negated: bool, value: &Expr, select: &Select) -> Result<Expr> {
        let probe = self.probe(select)?;
        one_column(&probe.result)?;
        let first = |row: Vec<Value>| row.into_iter().next().unwrap_or(Value::Null);
        let list = (!probe.correlated).then(|| probe.result.rows.into_iter().map(first).collect());
        Ok(Expr::Inner {
            test: SubqueryTest::In {
                negated,
                value: self.boxed(value)?,
                list,
            },
            affinity: probe.affinity,
            select: Box::new(select.clone()),
        })
    }

    #[inline(never)]
    fn pattern(
        &mut self,
        op: PatternOp,
        negated: bool,
        value: &Expr,
        pattern: &Expr,
        escape: &Option<Box<Expr>>,
    ) -> Result<Expr> {
        Ok(Expr::Pattern {
            op,
            negated,
            value: self.boxed(value)?,
            pattern: self.boxed(pattern)?,
            escape: self.optional(escape)?,
        })
    }

    #[inline(never)]
    fn aggregate(
        &mut self,
        func: AggregateFunc,
        arg: &Option<Box<Expr>>,
        distinct: bool,
        separator: &Option<Box<Expr>>,
    ) -> Result<Expr> {
        let (own, outside) = (self.own, self.outside);
        let arg = self.optional(arg)?;
        let separator = self.optional(separator)?;
        // An aggregate whose arguments name only columns of an outer
        // query is an aggregate of that query, as in SQLite.
        if self.outside > outside && self.own == own {
            let what = "an aggregate of an outer query in a subquery";
            return Err(Error::Unsupported(what.to_string()));
        }
        Ok(Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        })
    }

    #[inline(never)]
    fn between(&mut self, negated: bool, value: &Expr, low: &Expr, high: &Expr) -> Result<Expr> {
        Ok(Expr::Between {
            negated,
            value: self.operand(value)?,
            low: self.operand(low)?,
            high: self.operand(high)?,
        })
    }

    #[inline(never)]
    fn in_list(&mut self, negated: bool, value: &Expr, list: &[Expr]) -> Result<Expr> {
        let mut items = Vec::with_capacity(list.len());
        for item in list {
            items.push(self.expr(item)?);
        }
        Ok(Expr::InList {
            negated,
            value: self.boxed(value)?,
            list: items,
        })
    }

    #[inline(never)]
    fn case(
        &mut self,
        base: &Option<Box<Expr>>,
        branches: &[(Expr, Expr)],
        otherwise: &Option<Box<Expr>>,
    ) -> Result<Expr> {
        let base = self.optional(base)?;
        let mut resolved = Vec::with_capacity(branches.len());
        for (when, then) in branches {
            resolved.push((self.expr(when)?, self.expr(then)?));
        }
        Ok(Expr::Case {
            base,
            branches: resolved,
            otherwise: self.optional(otherwise)?,
        })
    }

    #[inline(never)]
    fn function(&mut self, name: &str, args: &[Expr]) -> Result<Expr> {
        let mut resolved = Vec::with_capacity(args.len());
        for arg in args {
            resolved.push(self.expr(arg)?);
        }
        Ok(Expr::Function {
            name: name.to_string(),
            args: resolved,
        })
    }

    /// An operand of a comparison. A subquery there must give one column:
    /// its row is a row value, which a comparison does not take.
    fn operand(&mut self, expr: &Expr) -> Result<Box<Expr>> {
        if let Expr::Subquery(inner) = expr {
            let probe = self.probe(inner)?;
            if probe.result.columns.len() != 1 {
                return Err(Error::Sql("row value misused".to_string()));
            }
            return Ok(Box::new(self.scalar(inner, probe)));
        }
        self.boxed(expr)
    }

    fn boxed(&mut self, expr: &Expr) -> Result<Box<Expr>> {
        Ok(Box::new(self.expr(expr)?))
    }

    fn optional(&mut self, expr: &Option<Box<Expr>>) -> Result<Option<Box<Expr>>> {
        match expr {
            Some(inner) => Ok(Some(self.boxed(inner)?)),
            None => Ok(None),
        }
    }
}

/// What the first run of a subquery gives.
struct Probe {
    result: QueryResult,
    /// The affinity of the first result column.
    affinity: Option<Affinity>,
    /// Whether the subquery read a column of the row of the query.
    correlated: bool,
}

/// The `SELECT` of `EXISTS`: only whether it gives a row counts, so, as in
/// SQLite, its `ORDER BY` terms and its result columns do not run. They are
/// still resolved, so an unknown name or a position out of range is an
/// error, as in SQLite. The copy has `rows_only` (see `select_body`): its
/// result columns are bound but never run. `DISTINCT`, `GROUP BY`, `HAVING`
/// and the aggregates still decide the number of rows, and the argument of
/// an aggregate still runs for each row. A `GROUP BY` position or alias and
/// a `HAVING` alias run the expression of the column, as in SQLite. Each
/// `ORDER BY` term that is not a position or a name becomes
/// `CASE WHEN 0 THEN <expr> END`. `LIMIT` and `OFFSET` stay.
fn exists_select(select: &Select) -> Box<Select> {
    let mut changed = select.clone();
    changed.rows_only = true;
    for term in &mut changed.order_by {
        // A bare integer is the position of a result column, and a bare
        // name can be the alias of one. Neither runs anything.
        let bare = match &term.expr {
            Expr::Plus(inner) => inner,
            other => other,
        };
        if !matches!(bare, Expr::Literal(Value::Integer(_)) | Expr::Column { .. }) {
            term.expr = never_run(term.expr.clone());
        }
    }
    Box::new(changed)
}

/// SQLite flattens a subquery in `FROM` into a query whose rows nobody
/// reads (a `SELECT` in a trigger body, or the `SELECT` of `EXISTS`), and
/// then drops its `ORDER BY`: a `RAISE` there never runs. `rsqlite` does not
/// flatten, so it refuses such a `RAISE` (README, "Known differences").
/// SQLite keeps the `ORDER BY` when the outer query has an aggregate,
/// `GROUP BY` or `HAVING`, or when the subquery has `DISTINCT`, an
/// aggregate, `GROUP BY`, `HAVING` or `OFFSET`; `rsqlite` runs these as
/// SQLite does.
pub(super) fn refuse_unread_raise(select: &Select) -> Result<()> {
    let Some(from) = select.from.as_ref().filter(|_| !grouped(select)) else {
        return Ok(());
    };
    let tables = std::iter::once(&from.first).chain(from.joins.iter().map(|join| &join.table));
    for inner in tables.filter_map(|table| table.subquery.as_deref()) {
        if inner.distinct || inner.offset != 0 || grouped(inner) {
            continue;
        }
        // SQLite drops the whole term, so a `RAISE` in a subquery of the
        // term never runs either.
        if inner.order_by.iter().any(|term| raises(&term.expr)) {
            let what = "RAISE in the ORDER BY of a subquery in FROM whose rows nobody reads";
            return Err(Error::Unsupported(what.to_string()));
        }
        refuse_unread_raise(inner)?;
    }
    Ok(())
}

/// Whether `expr` has a `RAISE`, also inside a subquery of it.
fn raises(expr: &Expr) -> bool {
    any_node(expr, &|expr| match expr {
        Expr::Raise { .. } => true,
        Expr::Subquery(select)
        | Expr::Exists(select)
        | Expr::InSelect { select, .. }
        | Expr::Inner { select, .. } => select_raises(select),
        _ => false,
    })
}

/// Whether a part of `select` has a `RAISE`, also inside a subquery.
fn select_raises(select: &Select) -> bool {
    let columns = select.columns.iter().filter_map(|column| match column {
        ResultColumn::Expr { expr, .. } => Some(expr),
        ResultColumn::Star => None,
    });
    let joins = select.from.iter().flat_map(|from| from.joins.iter());
    let tables = select.from.iter().flat_map(|from| {
        std::iter::once(&from.first).chain(from.joins.iter().map(|join| &join.table))
    });
    let common = select.with.iter().flat_map(|with| with.tables.iter());
    common.map(|table| &table.query).any(query_raises)
        || tables
            .filter_map(|table| table.subquery.as_deref())
            .any(select_raises)
        || columns
            .chain(joins.filter_map(|join| join.on.as_ref()))
            .chain(&select.where_clause)
            .chain(&select.group_by)
            .chain(&select.having)
            .chain(select.order_by.iter().map(|term| &term.expr))
            .any(raises)
}

/// Whether a part of `query` has a `RAISE`, also inside a subquery.
fn query_raises(query: &Query) -> bool {
    match query {
        Query::Select(select) => select_raises(select),
        Query::Compound(compound) => {
            let parts = std::iter::once(&compound.first);
            parts
                .chain(compound.rest.iter().map(|(_, select)| select))
                .any(select_raises)
                || compound.order_by.iter().any(|term| raises(&term.expr))
        }
    }
}

/// Whether `select` has `GROUP BY`, `HAVING` or an aggregate in a result
/// column.
fn grouped(select: &Select) -> bool {
    let aggregate = |expr: &Expr| matches!(expr, Expr::Aggregate { .. });
    let has_aggregate = |column: &ResultColumn| match column {
        ResultColumn::Expr { expr, .. } => any_node(expr, &aggregate),
        ResultColumn::Star => false,
    };
    !select.group_by.is_empty()
        || select.having.is_some()
        || select.columns.iter().any(has_aggregate)
}

/// `CASE WHEN 0 THEN <expr> END`: `expr` is resolved but never runs.
fn never_run(expr: Expr) -> Expr {
    Expr::Case {
        base: None,
        branches: vec![(Expr::Literal(Value::Integer(0)), expr)],
        otherwise: None,
    }
}

/// Whether `expr` or a part of it (not a part of a subquery) is `is`.
fn any_node(expr: &Expr, is: &dyn Fn(&Expr) -> bool) -> bool {
    if is(expr) {
        return true;
    }
    let one = |expr: &Expr| any_node(expr, is);
    let boxed = |expr: &Option<Box<Expr>>| expr.as_deref().is_some_and(one);
    match expr {
        Expr::Literal(_)
        | Expr::Column { .. }
        | Expr::Subquery(_)
        | Expr::Exists(_)
        | Expr::Outer { .. }
        | Expr::Inner { .. } => false,
        Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) | Expr::Plus(inner) => {
            one(inner)
        }
        Expr::Cast { value, .. } | Expr::InSelect { value, .. } | Expr::IsTruth { value, .. } => {
            one(value)
        }
        Expr::Compare(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Binary(_, left, right) => one(left) || one(right),
        Expr::Pattern {
            value,
            pattern,
            escape,
            ..
        } => one(value) || one(pattern) || boxed(escape),
        Expr::Between {
            value, low, high, ..
        } => one(value) || one(low) || one(high),
        Expr::InList { value, list, .. } => one(value) || list.iter().any(one),
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            boxed(base)
                || branches.iter().any(|(when, then)| one(when) || one(then))
                || boxed(otherwise)
        }
        Expr::Function { args, .. } => args.iter().any(one),
        Expr::Aggregate { arg, separator, .. } => boxed(arg) || boxed(separator),
        Expr::Raise { message, .. } => boxed(message),
    }
}

/// A subquery as a value, or in `IN`, gives one column.
fn one_column(result: &QueryResult) -> Result<()> {
    match result.columns.len() {
        1 => Ok(()),
        count => Err(Error::Sql(format!(
            "sub-select returns {count} columns - expected 1"
        ))),
    }
}

fn first_value(result: QueryResult) -> Value {
    result
        .rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next())
        .unwrap_or(Value::Null)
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
    fn a_correlated_subquery_runs_for_each_row_and_a_wrong_name_is_an_error() {
        let mut db = database(
            "CREATE TABLE t(a); CREATE TABLE u(b); INSERT INTO t VALUES (1), (2); INSERT INTO u VALUES (2);",
        );
        assert_eq!(
            db.query("SELECT (SELECT b FROM u WHERE b = a) FROM t")
                .unwrap()
                .rows,
            vec![vec![Value::Null], vec![Value::Integer(2)]]
        );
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
        assert_eq!(
            one(
                &mut db,
                "SELECT a IN (SELECT n FROM e WHERE n = a), a IN (SELECT a) FROM t"
            ),
            vec![
                vec![Value::Integer(0), Value::Integer(1)],
                vec![Value::Integer(0), Value::Integer(1)],
                vec![Value::Integer(0), Value::Null],
            ]
        );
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
    fn an_outer_name_that_is_ambiguous_or_an_aggregate_of_the_outer_query() {
        let mut db = database("CREATE TABLE t(a); CREATE TABLE u(b); INSERT INTO t VALUES (1);");
        assert_eq!(
            sql_error(&mut db, "SELECT (SELECT a) FROM t, t AS t2"),
            "ambiguous column name: a"
        );
        let error = db
            .query("SELECT (SELECT count(t.a) FROM u) FROM t")
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Unsupported(ref message)
                if message == "an aggregate of an outer query in a subquery"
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

    /// The first body statement of the trigger `sql`, when that statement is
    /// a `SELECT`; else `None`.
    fn first_select(sql: &str) -> Option<crate::sql::Select> {
        use crate::sql::{parse, Statement};
        if let Statement::CreateTrigger(mut create) = parse(sql).unwrap().remove(0) {
            if let Statement::Select(select) = create.body.remove(0) {
                return Some(select);
            }
        }
        None
    }

    /// The `SELECT` of the body of a trigger with the body `body`.
    fn body_select(body: &str) -> crate::sql::Select {
        let sql = format!("CREATE TRIGGER g BEFORE INSERT ON t BEGIN {body}; END");
        first_select(&sql).unwrap()
    }

    #[test]
    fn the_helpers_give_nothing_for_another_statement() {
        assert!(first_select("SELECT 1").is_none());
        assert!(
            first_select("CREATE TRIGGER g BEFORE INSERT ON t BEGIN DELETE FROM t; END").is_none()
        );
        assert!(exprs(&body_select("SELECT * FROM t")).is_empty());
    }

    /// The expressions of the result columns of `select`.
    fn exprs(select: &crate::sql::Select) -> Vec<crate::sql::Expr> {
        use crate::sql::ResultColumn;
        let expr = |column: &ResultColumn| match column {
            ResultColumn::Expr { expr, .. } => Some(expr.clone()),
            _ => None,
        };
        select.columns.iter().filter_map(expr).collect()
    }

    #[test]
    fn any_node_finds_a_raise_in_each_kind_of_expression() {
        use super::any_node;
        use crate::sql::{Expr, Select, SubqueryTest};
        let raise = |expr: &Expr| matches!(expr, Expr::Raise { .. });
        let found = body_select(
            "SELECT NOT RAISE(IGNORE), -RAISE(IGNORE), ~RAISE(IGNORE), \
             CAST(RAISE(IGNORE) AS INT), RAISE(IGNORE) IN (SELECT 1), 1 = RAISE(IGNORE), \
             0 AND RAISE(IGNORE), 0 OR RAISE(IGNORE), 1 + RAISE(IGNORE), \
             'a' LIKE 'b' ESCAPE RAISE(IGNORE), 1 IN (2, RAISE(IGNORE)), \
             +CAST(RAISE(IGNORE) AS INT), RAISE(IGNORE) IS TRUE, \
             RAISE(IGNORE) BETWEEN 1 AND 2, 1 BETWEEN RAISE(IGNORE) AND 2, \
             1 BETWEEN 1 AND RAISE(IGNORE), \
             CASE RAISE(IGNORE) WHEN 1 THEN 2 END, CASE WHEN 1 THEN RAISE(IGNORE) END, \
             CASE WHEN 1 THEN 2 ELSE RAISE(IGNORE) END, abs(RAISE(IGNORE)), \
             count(RAISE(IGNORE)), group_concat(1, RAISE(IGNORE)), RAISE(IGNORE)",
        );
        for expr in exprs(&found) {
            assert!(any_node(&expr, &raise), "{expr:?}");
        }
        let not_found = body_select(
            "SELECT (SELECT RAISE(IGNORE)), EXISTS (SELECT RAISE(IGNORE)), a, 1, \
             'a' LIKE 'b', CASE WHEN 1 THEN 2 END, count(*), group_concat(a) FROM t",
        );
        let mut exprs = exprs(&not_found);
        exprs.push(Expr::Outer {
            value: Value::Null,
            affinity: None,
            name: None,
        });
        exprs.push(Expr::Inner {
            test: SubqueryTest::Exists,
            affinity: None,
            select: Box::new(Select::default()),
        });
        for expr in exprs {
            assert!(!any_node(&expr, &raise), "{expr:?}");
        }
        let aggregate = |expr: &Expr| matches!(expr, Expr::Aggregate { .. });
        let message = body_select("SELECT RAISE(ABORT, count(*))");
        assert!(any_node(&super::tests::exprs(&message)[0], &aggregate));
    }

    #[test]
    fn exists_never_runs_its_order_by_or_its_result_columns() {
        use super::{exists_select, never_run};
        use crate::sql::Expr;
        let select = body_select("SELECT *, a, RAISE(IGNORE) AS r FROM t ORDER BY a + 1 LIMIT 2");
        let changed = exists_select(&select);
        assert!(changed.rows_only && !select.rows_only);
        assert_eq!(changed.columns, select.columns);
        assert_eq!(changed.order_by.len(), 1);
        let term = select.order_by[0].expr.clone();
        assert_eq!(changed.order_by[0].expr, never_run(term));
        assert!(matches!(changed.order_by[0].expr, Expr::Case { .. }));
        assert_eq!((changed.limit, changed.from), (select.limit, select.from));
        let select = body_select("SELECT * FROM t ORDER BY 1, a DESC");
        let changed = exists_select(&select);
        assert_eq!(changed.order_by, select.order_by);
    }

    #[test]
    fn the_result_columns_of_exists_never_run_but_its_aggregates_do() {
        let mut db = database("CREATE TABLE e(v); INSERT INTO e VALUES (1), (2);");
        let overflow = "abs(-9223372036854775808)";
        for (sql, want) in [
            (
                format!("SELECT EXISTS (SELECT DISTINCT {overflow} FROM e)"),
                1,
            ),
            (
                format!("SELECT EXISTS (SELECT count(*) + {overflow} FROM e)"),
                1,
            ),
            (
                format!("SELECT EXISTS (SELECT {overflow} FROM e GROUP BY v HAVING 1)"),
                1,
            ),
            (
                format!("SELECT EXISTS (SELECT *, {overflow} FROM e GROUP BY 1)"),
                1,
            ),
            (
                "SELECT EXISTS (SELECT count(*) FROM e WHERE 0)".to_string(),
                1,
            ),
            (
                "SELECT EXISTS (SELECT v FROM e GROUP BY v HAVING v > 5)".to_string(),
                0,
            ),
        ] {
            let rows = db.query(&sql).unwrap().rows;
            assert_eq!(rows, vec![vec![Value::Integer(want)]], "{sql}");
        }
        for sql in [
            format!("SELECT EXISTS (SELECT sum({overflow}) FROM e)"),
            format!("SELECT EXISTS (SELECT {overflow} FROM e GROUP BY 1)"),
            format!("SELECT EXISTS (SELECT *, {overflow} FROM e GROUP BY 2)"),
            format!("SELECT EXISTS (SELECT {overflow} AS a FROM e GROUP BY a)"),
            format!("SELECT EXISTS (SELECT {overflow} AS a FROM e GROUP BY v HAVING a)"),
        ] {
            assert_eq!(sql_error(&mut db, &sql), "integer overflow", "{sql}");
        }
        let sql = format!("SELECT EXISTS (SELECT {overflow} AS v FROM e GROUP BY v)");
        assert_eq!(db.query(&sql).unwrap().rows, vec![vec![Value::Integer(1)]]);
    }

    #[test]
    fn a_raise_in_the_order_by_of_an_unread_subquery_in_from_is_refused() {
        use super::refuse_unread_raise;
        let raise = "ORDER BY RAISE(IGNORE)";
        for body in [
            format!("SELECT * FROM (SELECT a FROM t {raise})"),
            format!("SELECT * FROM (SELECT a FROM t {raise} LIMIT 5) WHERE a > 0"),
            format!("SELECT DISTINCT a FROM (SELECT a FROM t {raise})"),
            "SELECT * FROM t AS u, (SELECT a FROM t ORDER BY 1 + RAISE(IGNORE))".to_string(),
            format!("SELECT * FROM (SELECT * FROM (SELECT a FROM t {raise}))"),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY EXISTS (SELECT 1 WHERE RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY a IN (SELECT a FROM t GROUP BY RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT 1 FROM t HAVING RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT 1 FROM t ORDER BY RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT 1 FROM t JOIN t AS u ON RAISE(IGNORE)))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT * FROM (SELECT RAISE(IGNORE))))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (WITH q AS (SELECT RAISE(IGNORE)) SELECT * FROM q))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (WITH q AS (SELECT 1 UNION SELECT RAISE(IGNORE)) SELECT * FROM q))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (WITH q AS (SELECT 1 UNION SELECT 2 ORDER BY RAISE(IGNORE)) SELECT * FROM q))".to_string(),
        ] {
            let error = refuse_unread_raise(&body_select(&body)).unwrap_err();
            let want =
                "unsupported: RAISE in the ORDER BY of a subquery in FROM whose rows nobody reads";
            assert_eq!(error.to_string(), want, "{body}");
        }
        for body in [
            "SELECT 1".to_string(),
            "SELECT * FROM t".to_string(),
            format!("SELECT count(*) FROM (SELECT a FROM t {raise})"),
            format!("SELECT a FROM (SELECT a FROM t {raise}) GROUP BY a"),
            format!("SELECT a FROM (SELECT a FROM t {raise}) HAVING 1"),
            format!("SELECT * FROM (SELECT DISTINCT a FROM t {raise})"),
            format!("SELECT * FROM (SELECT a, count(*) FROM t GROUP BY a {raise})"),
            format!("SELECT * FROM (SELECT a FROM t {raise} LIMIT 1 OFFSET 1)"),
            "SELECT * FROM t AS u, (SELECT a FROM t ORDER BY a)".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (SELECT * FROM t))".to_string(),
            "SELECT * FROM (SELECT a FROM t ORDER BY (WITH q AS (SELECT 1 UNION SELECT 2 ORDER BY 1) SELECT * FROM q))".to_string(),
        ] {
            assert!(refuse_unread_raise(&body_select(&body)).is_ok(), "{body}");
        }
    }

    #[test]
    fn a_trigger_refuses_a_raise_in_an_unread_subquery_order_by() {
        let mut db = database(
            "CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1), (2); \
             CREATE TRIGGER g BEFORE INSERT ON c BEGIN \
             SELECT 1 WHERE EXISTS (SELECT * FROM (SELECT v FROM e ORDER BY RAISE(IGNORE))); END;",
        );
        let want =
            "unsupported: RAISE in the ORDER BY of a subquery in FROM whose rows nobody reads";
        assert_eq!(sql_error(&mut db, "INSERT INTO c VALUES (1)"), want);
        let mut db = database(
            "CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1), (2); \
             CREATE TRIGGER g BEFORE INSERT ON c BEGIN \
             SELECT * FROM (SELECT v FROM e ORDER BY RAISE(IGNORE)); END;",
        );
        assert_eq!(sql_error(&mut db, "INSERT INTO c VALUES (1)"), want);
        let rows = db.query("SELECT count(*) FROM c").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    }
}
