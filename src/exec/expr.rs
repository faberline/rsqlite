//! Expressions with their names bound to the columns of the tables of a
//! `FROM` clause.
//!
//! The row of a join is the values of all its tables, one table after
//! another. A column is an index into that row, and a rowid names the table
//! whose rowid it is.

use super::arith::{arith, bit_not, negate};
use super::compare::{and, compare, conversion, from_truth, or, truth, Conversion};
use super::pattern::{escape_of, pattern_value, Escape};
use super::table::{Column, Table};
use crate::error::{Error, Result};
use crate::sql::{Affinity, AggregateFunc, BinaryOp, CompareOp, Expr, PatternOp};
use crate::value::Value;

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
    /// `value [NOT] IN (items)`, compared with the conversion of the value.
    InList(Conversion, bool, Box<Bound>, Vec<Bound>),
    /// `CASE [base] WHEN ... END`. A branch is `(conversion, when, then)`; the
    /// conversion is the one of the base and the `WHEN`, and `None` with no base.
    Case {
        base: Option<Box<Bound>>,
        branches: Vec<(Conversion, Bound, Bound)>,
        otherwise: Option<Box<Bound>>,
    },
}

/// An aggregate call of a `SELECT`, with its argument bound to the columns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AggregateSpec {
    pub(crate) func: AggregateFunc,
    pub(crate) arg: Option<Bound>,
}

/// One row of the tables of a `FROM` clause: the rowid of each table, and
/// the values of all their columns.
pub(crate) struct Row<'a> {
    pub(crate) rowids: &'a [i64],
    pub(crate) values: &'a [Value],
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

/// Bind the names in `expr`. An aggregate call is added to `aggregates`, and
/// the bound expression reads its result. With `None` an aggregate call is an
/// error: the clause does not allow one.
pub(crate) fn bind_with(
    expr: &Expr,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<Bound> {
    Ok(match expr {
        Expr::Literal(value) => Bound::Literal(value.clone()),
        Expr::Column {
            table: qualifier,
            name,
        } => resolve(qualifier, name, tables)?,
        Expr::Not(inner) => Bound::Not(Box::new(bind_with(inner, tables, aggregates)?)),
        Expr::Compare(op, left, right) => {
            let (left, right) = bind_pair(left, right, tables, aggregates)?;
            let convert = conversion(affinity(&left, tables), affinity(&right, tables));
            Bound::Compare(*op, convert, left, right)
        }
        Expr::And(left, right) => {
            let (left, right) = bind_pair(left, right, tables, aggregates)?;
            Bound::And(left, right)
        }
        Expr::Or(left, right) => {
            let (left, right) = bind_pair(left, right, tables, aggregates)?;
            Bound::Or(left, right)
        }
        Expr::Binary(op, left, right) => {
            let (left, right) = bind_pair(left, right, tables, aggregates)?;
            Bound::Binary(*op, left, right)
        }
        Expr::Negate(inner) => Bound::Negate(Box::new(bind_with(inner, tables, aggregates)?)),
        Expr::BitNot(inner) => Bound::BitNot(Box::new(bind_with(inner, tables, aggregates)?)),
        Expr::Pattern {
            op,
            negated,
            value,
            pattern,
            escape,
        } => {
            let (value, pattern) = bind_pair(value, pattern, tables, aggregates)?;
            let escape = match escape.as_deref() {
                None => Escape::None,
                Some(Expr::Literal(literal)) => escape_of(literal)?,
                Some(_) => {
                    return Err(Error::Unsupported(
                        "an ESCAPE that is not a constant".into(),
                    ))
                }
            };
            Bound::Pattern {
                op: *op,
                negated: *negated,
                escape,
                value,
                pattern,
            }
        }
        Expr::Aggregate { func, arg } => {
            let Some(specs) = aggregates.as_mut() else {
                let name = func.name();
                return Err(Error::Sql(format!("misuse of aggregate function {name}()")));
            };
            // The argument of an aggregate has no aggregate in it.
            let arg = arg
                .as_deref()
                .map(|arg| bind_with(arg, tables, &mut None))
                .transpose()?;
            specs.push(AggregateSpec { func: *func, arg });
            Bound::Aggregate(specs.len() - 1)
        }
        Expr::InList {
            negated,
            value,
            list,
        } => {
            let value = bind_with(value, tables, aggregates)?;
            let convert = conversion(affinity(&value, tables), None);
            let items = list
                .iter()
                .map(|item| bind_with(item, tables, aggregates))
                .collect::<Result<Vec<Bound>>>()?;
            Bound::InList(convert, *negated, Box::new(value), items)
        }
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            let base = base
                .as_deref()
                .map(|base| bind_with(base, tables, aggregates))
                .transpose()?;
            let mut bound_branches = Vec::new();
            for (when, then) in branches {
                let when = bind_with(when, tables, aggregates)?;
                let convert = match &base {
                    Some(base) => conversion(affinity(base, tables), affinity(&when, tables)),
                    None => Conversion::None,
                };
                bound_branches.push((convert, when, bind_with(then, tables, aggregates)?));
            }
            let otherwise = otherwise
                .as_deref()
                .map(|otherwise| bind_with(otherwise, tables, aggregates))
                .transpose()?;
            Bound::Case {
                base: base.map(Box::new),
                branches: bound_branches,
                otherwise: otherwise.map(Box::new),
            }
        }
    })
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
/// the only table, and with two or more tables it is ambiguous.
fn resolve(qualifier: &Option<String>, name: &str, tables: &[Table]) -> Result<Bound> {
    if let Some(q) = qualifier {
        let source = tables
            .iter()
            .position(|table| table.name.eq_ignore_ascii_case(q))
            .ok_or_else(|| no_such_column(qualifier, name))?;
        return match tables[source].column_index(name) {
            Some(index) => Ok(Bound::Column(offset_of(tables, source) + index)),
            None if is_rowid_name(name) => Ok(Bound::Rowid(source)),
            None => Err(no_such_column(qualifier, name)),
        };
    }
    let found: Vec<(usize, usize)> = tables
        .iter()
        .enumerate()
        .filter_map(|(source, table)| table.column_index(name).map(|index| (source, index)))
        .collect();
    match found.as_slice() {
        [(source, index)] => Ok(Bound::Column(offset_of(tables, *source) + index)),
        [] if is_rowid_name(name) && tables.len() == 1 => Ok(Bound::Rowid(0)),
        [] if is_rowid_name(name) && tables.len() > 1 => Err(ambiguous(name)),
        [] => Err(no_such_column(qualifier, name)),
        _ => Err(ambiguous(name)),
    }
}

/// The affinity of an expression: a column has one, other expressions do not.
fn affinity(bound: &Bound, tables: &[Table]) -> Option<Affinity> {
    match bound {
        Bound::Column(index) => Some(column_at(tables, *index).affinity),
        Bound::Rowid(_) => Some(Affinity::Integer),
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
        _ => None,
    }
}

/// The value of the expression for one row.
pub(crate) fn eval(bound: &Bound, row: &Row) -> Value {
    match bound {
        Bound::Literal(value) => value.clone(),
        Bound::Column(index) => row.values[*index].clone(),
        Bound::Rowid(source) => Value::Integer(row.rowids[*source]),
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
        Bound::BitNot(inner) => bit_not(eval(inner, row)),
        Bound::Pattern {
            op,
            negated,
            escape,
            value,
            pattern,
        } => pattern_value(
            *op,
            *negated,
            *escape,
            &eval(value, row),
            &eval(pattern, row),
        ),
        // The executor replaces each aggregate by its result before this.
        Bound::Aggregate(_) => Value::Null,
        Bound::InList(convert, negated, value, items) => {
            eval_in(*convert, *negated, value, items, row)
        }
        Bound::Case {
            base,
            branches,
            otherwise,
        } => eval_case(base.as_deref(), branches, otherwise.as_deref(), row),
    }
}

/// `value [NOT] IN (items)`. An empty list gives 0, also for a NULL value.
/// Otherwise it is 1 when one item equals the value, else NULL when the value
/// or an item is NULL, else 0. The items after the first equal one are not
/// evaluated.
fn eval_in(convert: Conversion, negated: bool, value: &Bound, items: &[Bound], row: &Row) -> Value {
    if items.is_empty() {
        return Value::Integer(i64::from(negated));
    }
    let value = eval(value, row);
    let mut unknown = value == Value::Null;
    let mut found = false;
    for item in items {
        let item = eval(item, row);
        if item == Value::Null {
            unknown = true;
        } else if value != Value::Null
            && compare(CompareOp::Eq, value.clone(), item, convert) == Value::Integer(1)
        {
            found = true;
            break;
        }
    }
    let truth = if found {
        Some(true)
    } else if unknown {
        None
    } else {
        Some(false)
    };
    from_truth(truth.map(|t| t != negated))
}

/// `CASE [base] WHEN ... END`: the `THEN` of the first branch that is taken,
/// else `ELSE`, else NULL. The base is evaluated once. A branch that is not
/// taken is not evaluated.
fn eval_case(
    base: Option<&Bound>,
    branches: &[(Conversion, Bound, Bound)],
    otherwise: Option<&Bound>,
    row: &Row,
) -> Value {
    let base = base.map(|base| eval(base, row));
    for (convert, when, then) in branches {
        let when = eval(when, row);
        let taken = match &base {
            Some(base) => compare(CompareOp::Eq, base.clone(), when, *convert) == Value::Integer(1),
            None => truth(&when) == Some(true),
        };
        if taken {
            return eval(then, row);
        }
    }
    otherwise.map_or(Value::Null, |otherwise| eval(otherwise, row))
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
                rowids: &[9],
                values,
            },
        )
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
    fn a_join_row_has_one_rowid_for_each_source() {
        let rowid = eval(
            &Bound::Rowid(1),
            &Row {
                rowids: &[7, 9],
                values: &[],
            },
        );
        assert_eq!(rowid, Value::Integer(9));
        let row = Row {
            rowids: &[1, 2],
            values: &[Value::Null, Value::Null, Value::Null, Value::Integer(5)],
        };
        assert_eq!(eval(&Bound::Column(3), &row), Value::Integer(5));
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
        };
        assert_eq!(eval(&Bound::Aggregate(0), &row), Value::Null);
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
        let one = Value::Integer(1);
        let zero = Value::Integer(0);
        let null = Value::Null;
        assert_eq!(run(&t, "a IN (1, 5)", &values), one);
        assert_eq!(run(&t, "a IN (1, 2)", &values), zero);
        assert_eq!(run(&t, "a IN (1, NULL)", &values), null);
        assert_eq!(run(&t, "a IN (5, NULL)", &values), one);
        assert_eq!(run(&t, "NULL IN (1)", &values), null);
        assert_eq!(run(&t, "NULL IN ()", &values), zero);
        assert_eq!(run(&t, "NULL NOT IN ()", &values), one);
        assert_eq!(run(&t, "a NOT IN (1, NULL)", &values), null);
        assert_eq!(run(&t, "a NOT IN (1, 2)", &values), one);
        assert_eq!(run(&t, "a NOT IN (5)", &values), zero);
        // The text affinity of `b` makes 5 the text '5'.
        assert_eq!(run(&t, "b IN (5)", &values), one);
        // No affinity on the left: 5 is not '5'.
        assert_eq!(run(&t, "5 IN ('5')", &values), zero);
        let error = bind(&expr("a IN (x)"), std::slice::from_ref(&t)).unwrap_err();
        assert_eq!(error, Error::Sql("no such column: x".into()));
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
        // The branch after the first taken one is not evaluated.
        assert_eq!(
            run(&t, "CASE WHEN 1 THEN 7 WHEN 1/0 THEN 8 END", &values),
            Value::Integer(7)
        );
        // Names in every part of a CASE are bound.
        let tables = std::slice::from_ref(&t);
        let no_such = |text: &str| bind(&expr(text), tables).unwrap_err();
        assert_eq!(
            no_such("CASE x WHEN 1 THEN 2 END"),
            Error::Sql("no such column: x".into())
        );
        assert_eq!(
            no_such("CASE WHEN x THEN 2 END"),
            Error::Sql("no such column: x".into())
        );
        assert_eq!(
            no_such("CASE WHEN 1 THEN x END"),
            Error::Sql("no such column: x".into())
        );
        assert_eq!(
            no_such("CASE WHEN 1 THEN 2 ELSE x END"),
            Error::Sql("no such column: x".into())
        );
    }

    #[test]
    fn between_runs() {
        let t = table("CREATE TABLE t(a INTEGER)");
        let values = [Value::Integer(5)];
        assert_eq!(run(&t, "a BETWEEN 1 AND 5", &values), Value::Integer(1));
        assert_eq!(run(&t, "a NOT BETWEEN 1 AND 5", &values), Value::Integer(0));
        assert_eq!(run(&t, "a BETWEEN NULL AND 9", &values), Value::Null);
        assert_eq!(run(&t, "a BETWEEN 6 AND NULL", &values), Value::Integer(0));
    }
}
