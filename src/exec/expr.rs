//! Expressions with their names bound to the columns of one table.

use super::arith::{arith, negate};
use super::compare::{and, compare, conversion, from_truth, or, truth, Conversion};
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{Affinity, AggregateFunc, BinaryOp, CompareOp, Expr};
use crate::value::Value;

/// The names that mean the rowid when no column has that name.
pub(crate) const ROWID_NAMES: [&str; 3] = ["rowid", "oid", "_rowid_"];

/// An expression that is ready to run on a row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bound {
    Literal(Value),
    /// The column with this index.
    Column(usize),
    Rowid,
    Not(Box<Bound>),
    Compare(CompareOp, Conversion, Box<Bound>, Box<Bound>),
    And(Box<Bound>, Box<Bound>),
    Or(Box<Bound>, Box<Bound>),
    Binary(BinaryOp, Box<Bound>, Box<Bound>),
    Negate(Box<Bound>),
    /// The result of the aggregate call with this index in the query. The
    /// executor replaces it by a literal before a row is evaluated.
    Aggregate(usize),
}

/// One aggregate call of a query: its function and its argument.
pub(crate) struct AggregateSpec {
    pub(crate) func: AggregateFunc,
    pub(crate) arg: Option<Bound>,
}

/// One row of a table: its rowid and the values of its columns.
pub(crate) struct Row<'a> {
    pub(crate) rowid: i64,
    pub(crate) values: &'a [Value],
}

fn no_such_column(table: &Option<String>, name: &str) -> Error {
    let qualifier = table.as_ref().map(|t| format!("{t}.")).unwrap_or_default();
    Error::Sql(format!("no such column: {qualifier}{name}"))
}

/// Bind the names in `expr` to the columns of `table`. `None` is a `SELECT`
/// without `FROM`, which has no columns. An aggregate call is an error here.
pub(crate) fn bind(expr: &Expr, table: Option<&Table>) -> Result<Bound> {
    bind_with(expr, table, &mut None)
}

/// Bind `expr` as [`bind`] does. When `aggregates` is `Some`, an aggregate
/// call is added to it, and the result is its index. `None` refuses one.
pub(crate) fn bind_with(
    expr: &Expr,
    table: Option<&Table>,
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    let pair = |left: &Expr,
                right: &Expr,
                aggregates: &mut Option<Vec<AggregateSpec>>|
     -> Result<(Box<Bound>, Box<Bound>)> {
        Ok((
            Box::new(bind_with(left, table, aggregates)?),
            Box::new(bind_with(right, table, aggregates)?),
        ))
    };
    Ok(match expr {
        Expr::Literal(value) => Bound::Literal(value.clone()),
        Expr::Column {
            table: qualifier,
            name,
        } => {
            let known = table.filter(|table| {
                let matches = |q: &String| q.eq_ignore_ascii_case(&table.name);
                qualifier.as_ref().is_none_or(matches)
            });
            let table = known.ok_or_else(|| no_such_column(qualifier, name))?;
            match table.column_index(name) {
                Some(index) => Bound::Column(index),
                None if ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) => Bound::Rowid,
                None => return Err(no_such_column(qualifier, name)),
            }
        }
        Expr::Not(inner) => Bound::Not(Box::new(bind_with(inner, table, aggregates)?)),
        Expr::Compare(op, left, right) => {
            let (left, right) = pair(left, right, aggregates)?;
            let convert = conversion(affinity(&left, table), affinity(&right, table));
            Bound::Compare(*op, convert, left, right)
        }
        Expr::And(left, right) => {
            let (left, right) = pair(left, right, aggregates)?;
            Bound::And(left, right)
        }
        Expr::Or(left, right) => {
            let (left, right) = pair(left, right, aggregates)?;
            Bound::Or(left, right)
        }
        Expr::Binary(op, left, right) => {
            let (left, right) = pair(left, right, aggregates)?;
            Bound::Binary(*op, left, right)
        }
        Expr::Negate(inner) => Bound::Negate(Box::new(bind_with(inner, table, aggregates)?)),
        Expr::Aggregate { func, arg } => {
            let Some(specs) = aggregates.as_mut() else {
                let name = func.name();
                return Err(Error::Sql(format!("misuse of aggregate function {name}()")));
            };
            // An aggregate inside an aggregate is a misuse too.
            let arg = match arg {
                Some(arg) => Some(bind_with(arg, table, &mut None)?),
                None => None,
            };
            specs.push(AggregateSpec { func: *func, arg });
            Bound::Aggregate(specs.len() - 1)
        }
    })
}

/// The affinity of an expression: a column has one, other expressions do not.
fn affinity(bound: &Bound, table: Option<&Table>) -> Option<Affinity> {
    match bound {
        Bound::Column(index) => table.map(|table| table.columns[*index].affinity),
        Bound::Rowid => Some(Affinity::Integer),
        _ => None,
    }
}

/// The name of a result column that is a column of the table, as SQLite
/// gives it: the declared name of the column.
pub(crate) fn column_name(bound: &Bound, table: Option<&Table>) -> Option<String> {
    let table = table?;
    match bound {
        Bound::Column(index) => Some(table.columns[*index].name.clone()),
        Bound::Rowid => Some(match table.rowid_alias {
            Some(alias) => table.columns[alias].name.clone(),
            None => "rowid".to_string(),
        }),
        _ => None,
    }
}

/// The value of the expression for one row.
pub(crate) fn eval(bound: &Bound, row: &Row) -> Value {
    match bound {
        Bound::Literal(value) => value.clone(),
        Bound::Column(index) => row.values[*index].clone(),
        Bound::Rowid => Value::Integer(row.rowid),
        Bound::Not(inner) => from_truth(truth(&eval(inner, row)).map(|t| !t)),
        Bound::Compare(op, convert, left, right) => {
            compare(*op, eval(left, row), eval(right, row), *convert)
        }
        Bound::And(left, right) => {
            from_truth(and(truth(&eval(left, row)), truth(&eval(right, row))))
        }
        Bound::Or(left, right) => from_truth(or(truth(&eval(left, row)), truth(&eval(right, row)))),
        Bound::Binary(op, left, right) => arith(*op, eval(left, row), eval(right, row)),
        Bound::Negate(inner) => negate(eval(inner, row)),
        // The executor replaces every aggregate before a row is evaluated.
        Bound::Aggregate(_) => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{ObjectKind, SchemaEntry};
    use crate::sql::{parse, AggregateFunc, BinaryOp, ResultColumn, Statement};

    fn table(sql: &str) -> Table {
        let entry = SchemaEntry {
            rowid: 1,
            kind: ObjectKind::Table,
            name: "t".into(),
            table_name: "t".into(),
            root_page: 2,
            sql: Some(sql.into()),
        };
        Table::find(&[entry], "t").unwrap()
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
        let bound = bind(&expr(text), Some(table)).unwrap();
        eval(&bound, &Row { rowid: 9, values })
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
        let error = |text: &str, table: Option<&Table>| bind(&expr(text), table).unwrap_err();
        let sql = |m: &str| Error::Sql(m.into());
        assert_eq!(error("x", Some(&t)), sql("no such column: x"));
        assert_eq!(error("t.x", Some(&t)), sql("no such column: t.x"));
        assert_eq!(error("u.a", Some(&t)), sql("no such column: u.a"));
        assert_eq!(error("a", None), sql("no such column: a"));
        assert_eq!(error("NOT x", Some(&t)), sql("no such column: x"));
        assert_eq!(error("1 = x", Some(&t)), sql("no such column: x"));
        assert_eq!(error("x = 1", Some(&t)), sql("no such column: x"));
        assert_eq!(error("1 AND x", Some(&t)), sql("no such column: x"));
        assert_eq!(error("x OR 1", Some(&t)), sql("no such column: x"));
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
        let no_table = bind(&expr("1 < 2"), None).unwrap();
        let row = Row {
            rowid: 0,
            values: &[],
        };
        assert_eq!(eval(&no_table, &row), one);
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
        let error = bind(&expr("1 + x"), Some(&t)).unwrap_err();
        assert!(error.to_string().contains("no such column: x"), "{error}");
    }

    #[test]
    fn aggregates_bind_only_where_they_are_collected() {
        let t = table("CREATE TABLE t(a INTEGER)");
        // Without a list of aggregates, a call is a misuse.
        let misuse = |text: &str| bind(&expr(text), Some(&t)).unwrap_err();
        let sql = |m: &str| Error::Sql(m.into());
        assert_eq!(
            misuse("count(*)"),
            sql("misuse of aggregate function count()")
        );
        assert_eq!(
            misuse("sum(count(a))"),
            sql("misuse of aggregate function sum()")
        );
        // An aggregate inside an aggregate is refused even in a list.
        let mut specs = Some(Vec::new());
        let nested = bind_with(&expr("sum(count(a))"), Some(&t), &mut specs);
        assert_eq!(
            nested.unwrap_err(),
            sql("misuse of aggregate function count()")
        );
        assert_eq!(
            misuse("1 + max(a)"),
            sql("misuse of aggregate function max()")
        );

        let mut specs = Some(Vec::new());
        let bound = bind_with(
            &expr("count(a) + sum(a * 2) + count(*)"),
            Some(&t),
            &mut specs,
        )
        .unwrap();
        let specs = specs.unwrap();
        let funcs: Vec<AggregateFunc> = specs.iter().map(|spec| spec.func).collect();
        assert_eq!(
            funcs,
            [
                AggregateFunc::Count,
                AggregateFunc::Sum,
                AggregateFunc::Count
            ]
        );
        assert!(specs[0].arg.is_some() && specs[2].arg.is_none());
        let values = [Value::Integer(4)];
        let row = Row {
            rowid: 1,
            values: &values,
        };
        // The aggregates are still `Bound::Aggregate` until the executor
        // replaces them; `eval` gives NULL for one.
        assert_eq!(eval(&Bound::Aggregate(0), &row), Value::Null);
        assert_eq!(
            bound,
            Bound::Binary(
                BinaryOp::Add,
                Box::new(Bound::Binary(
                    BinaryOp::Add,
                    Box::new(Bound::Aggregate(0)),
                    Box::new(Bound::Aggregate(1)),
                )),
                Box::new(Bound::Aggregate(2)),
            )
        );
    }

    #[test]
    fn the_name_of_a_result_column() {
        let with_alias = table("CREATE TABLE t(Id INTEGER PRIMARY KEY, B)");
        let plain = table("CREATE TABLE t(Id, B)");
        let name = |table: &Table, text: &str| {
            column_name(&bind(&expr(text), Some(table)).unwrap(), Some(table))
        };
        assert_eq!(name(&plain, "b"), Some("B".into()));
        assert_eq!(name(&plain, "oid"), Some("rowid".into()));
        assert_eq!(name(&with_alias, "rowid"), Some("Id".into()));
        assert_eq!(name(&plain, "b = 1"), None);
        assert_eq!(column_name(&Bound::Literal(Value::Null), None), None);
    }
}
