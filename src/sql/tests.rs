//! Tests of the parser: the statements and the expressions.

use super::*;
use crate::error::Error;
use crate::value::Value;

fn one(sql: &str) -> Statement {
    let mut statements = parse(sql).unwrap();
    assert_eq!(statements.len(), 1, "{sql}");
    statements.remove(0)
}

fn select(sql: &str) -> Select {
    match one(sql) {
        Statement::Select(select) => select,
        other => panic!("not a SELECT: {other:?}"),
    }
}

/// The expression of `WHERE` in `SELECT 1 WHERE <text>`.
fn expr(text: &str) -> Expr {
    select(&format!("SELECT 1 WHERE {text}"))
        .where_clause
        .unwrap()
}

fn error(sql: &str) -> Error {
    parse(sql).unwrap_err()
}

fn syntax(sql: &str) -> String {
    match error(sql) {
        Error::Syntax(message) => message,
        other => panic!("not a syntax error for `{sql}`: {other:?}"),
    }
}

fn unsupported(sql: &str) -> String {
    match error(sql) {
        Error::Unsupported(message) => message,
        other => panic!("not an unsupported error for `{sql}`: {other:?}"),
    }
}

fn col(name: &str) -> Expr {
    Expr::Column {
        table: None,
        name: name.into(),
    }
}

fn int(i: i64) -> Expr {
    Expr::Literal(Value::Integer(i))
}

fn cmp(op: CompareOp, left: Expr, right: Expr) -> Expr {
    Expr::Compare(op, Box::new(left), Box::new(right))
}

fn item(expr: Expr, text: &str) -> ResultColumn {
    ResultColumn::Expr {
        expr,
        alias: None,
        text: text.into(),
    }
}

#[test]
fn a_select_with_every_clause() {
    let got = select(
        "select all *, a, t.b as x, 'k' \"y z\" from t where a = 1 \
         order by a desc, b asc, c limit 10 offset 2",
    );
    let term = |name: &str, descending| OrderTerm {
        expr: col(name),
        descending,
    };
    let want = Select {
        distinct: false,
        columns: vec![
            ResultColumn::Star,
            item(col("a"), "a"),
            ResultColumn::Expr {
                expr: Expr::Column {
                    table: Some("t".into()),
                    name: "b".into(),
                },
                alias: Some("x".into()),
                text: "t.b".into(),
            },
            ResultColumn::Expr {
                expr: Expr::Literal(Value::Text("k".into())),
                alias: Some("y z".into()),
                text: "'k'".into(),
            },
        ],
        from: Some(FromClause {
            first: TableRef {
                name: "t".into(),
                alias: None,
            },
            joins: vec![],
        }),
        where_clause: Some(cmp(CompareOp::Eq, col("a"), int(1))),
        order_by: vec![term("a", true), term("b", false), term("c", false)],
        limit: Some(10),
        offset: 2,
    };
    assert_eq!(got, want);
}

fn table_ref(name: &str, alias: Option<&str>) -> TableRef {
    TableRef {
        name: name.into(),
        alias: alias.map(Into::into),
    }
}

fn qualified(table: &str, name: &str) -> Expr {
    Expr::Column {
        table: Some(table.into()),
        name: name.into(),
    }
}

#[test]
fn from_clause_forms() {
    let from = |sql: &str| select(sql).from.unwrap();
    let alone = |first: TableRef| FromClause {
        first,
        joins: vec![],
    };
    let join = |kind, table, on| Join { kind, table, on };
    let i_equal = |left: &str, right: &str| {
        Some(cmp(
            CompareOp::Eq,
            qualified(left, "i"),
            qualified(right, "i"),
        ))
    };

    assert_eq!(from("SELECT * FROM a"), alone(table_ref("a", None)));
    assert_eq!(
        from("SELECT * FROM a AS x"),
        alone(table_ref("a", Some("x")))
    );
    assert_eq!(from("SELECT * FROM a x"), alone(table_ref("a", Some("x"))));
    assert_eq!(
        from("SELECT * FROM a, b"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(JoinKind::Inner, table_ref("b", None), None)],
        }
    );
    assert_eq!(
        from("SELECT * FROM a CROSS JOIN b"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(JoinKind::Inner, table_ref("b", None), None)],
        }
    );
    assert_eq!(
        from("SELECT * FROM a JOIN b"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(JoinKind::Inner, table_ref("b", None), None)],
        }
    );
    assert_eq!(
        from("SELECT * FROM a INNER JOIN b ON a.i = b.i"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(
                JoinKind::Inner,
                table_ref("b", None),
                i_equal("a", "b")
            )],
        }
    );
    assert_eq!(
        from("SELECT * FROM a LEFT JOIN b ON a.i = b.i"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(
                JoinKind::Left,
                table_ref("b", None),
                i_equal("a", "b")
            )],
        }
    );
    assert_eq!(
        from("SELECT * FROM a LEFT OUTER JOIN b AS y ON a.i = y.i"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(
                JoinKind::Left,
                table_ref("b", Some("y")),
                i_equal("a", "y"),
            )],
        }
    );
    assert_eq!(
        from("SELECT * FROM a, b JOIN c ON b.i = c.i"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![
                join(JoinKind::Inner, table_ref("b", None), None),
                join(JoinKind::Inner, table_ref("c", None), i_equal("b", "c")),
            ],
        }
    );
    // The alias stops at WHERE, and LEFT is a join word, not an alias.
    let got = select("SELECT * FROM a x WHERE x.i = 1");
    assert_eq!(got.from, Some(alone(table_ref("a", Some("x")))));
    assert_eq!(
        got.where_clause,
        Some(cmp(CompareOp::Eq, qualified("x", "i"), int(1)))
    );
    assert_eq!(
        from("SELECT * FROM a LEFT JOIN b ON 1"),
        FromClause {
            first: table_ref("a", None),
            joins: vec![join(JoinKind::Left, table_ref("b", None), Some(int(1)))],
        }
    );
}

#[test]
fn a_select_without_from_and_the_forms_of_limit() {
    let got = select("SELECT 1, NULL");
    assert_eq!(
        got.columns,
        vec![item(int(1), "1"), item(Expr::Literal(Value::Null), "NULL")]
    );
    assert_eq!((got.from, got.limit, got.offset), (None, None, 0));
    let limits = |sql: &str| {
        let s = select(sql);
        (s.limit, s.offset)
    };
    assert_eq!(limits("SELECT * FROM \"my table\" LIMIT 5"), (Some(5), 0));
    assert_eq!(limits("SELECT * FROM t LIMIT 3, 7"), (Some(7), 3));
    assert_eq!(limits("SELECT * FROM t LIMIT -1 OFFSET +4"), (Some(-1), 4));
}

#[test]
fn literals() {
    assert_eq!(expr("1.5"), Expr::Literal(Value::Real(1.5)));
    assert_eq!(expr("'a'"), Expr::Literal(Value::Text("a".into())));
    assert_eq!(expr("x'01'"), Expr::Literal(Value::Blob(vec![1])));
    assert_eq!(expr("null"), Expr::Literal(Value::Null));
    assert_eq!(expr("TRUE"), int(1));
    assert_eq!(expr("false"), int(0));
    // A quoted word is a name, not a constant.
    assert_eq!(expr("\"null\""), col("null"));
    assert_eq!(expr("[true]"), col("true"));
}

#[test]
fn a_sign_before_a_number() {
    assert_eq!(expr("-5"), int(-5));
    assert_eq!(expr("+5"), int(5));
    assert_eq!(expr("- -5"), int(5));
    assert_eq!(expr("-(5)"), int(-5));
    assert_eq!(expr("-1.5"), Expr::Literal(Value::Real(-1.5)));
    assert_eq!(expr("+1.5"), Expr::Literal(Value::Real(1.5)));
    assert_eq!(
        expr("9223372036854775808"),
        Expr::Literal(Value::Real(9_223_372_036_854_775_808.0))
    );
    assert_eq!(expr("-9223372036854775808"), int(i64::MIN));
    assert_eq!(expr("-(9223372036854775808)"), int(i64::MIN));
    assert_eq!(
        expr("- -9223372036854775808"),
        Expr::Literal(Value::Real(9_223_372_036_854_775_808.0))
    );
    assert_eq!(expr("-a"), Expr::Negate(Box::new(col("a"))));
    assert_eq!(expr("+a"), col("a"));
    assert_eq!(expr("+'a'"), Expr::Literal(Value::Text("a".into())));
    assert_eq!(
        expr("- -a"),
        Expr::Negate(Box::new(Expr::Negate(Box::new(col("a")))))
    );
    assert_eq!(syntax("SELECT -"), "incomplete input");
}

#[test]
fn arithmetic_operator_order() {
    let bin = |op, l, r| Expr::Binary(op, Box::new(l), Box::new(r));
    let a = || col("a");
    let b = || col("b");
    let c = || col("c");
    let d = || col("d");
    assert_eq!(
        expr("1 + 2 * 3"),
        bin(BinaryOp::Add, int(1), bin(BinaryOp::Mul, int(2), int(3)))
    );
    assert_eq!(
        expr("a - b - c"),
        bin(BinaryOp::Sub, bin(BinaryOp::Sub, a(), b()), c())
    );
    assert_eq!(
        expr("a * b / c % d"),
        bin(
            BinaryOp::Rem,
            bin(BinaryOp::Div, bin(BinaryOp::Mul, a(), b()), c()),
            d()
        )
    );
    assert_eq!(
        expr("a + b < c"),
        cmp(CompareOp::Lt, bin(BinaryOp::Add, a(), b()), c())
    );
    assert_eq!(
        expr("a = b + 1"),
        cmp(CompareOp::Eq, a(), bin(BinaryOp::Add, b(), int(1)))
    );
    assert_eq!(
        expr("-a * b"),
        bin(BinaryOp::Mul, Expr::Negate(Box::new(a())), b())
    );
    assert_eq!(expr("a - -1"), bin(BinaryOp::Sub, a(), int(-1)));
    assert_eq!(
        expr("(a + b) * c"),
        bin(BinaryOp::Mul, bin(BinaryOp::Add, a(), b()), c())
    );
    // Arithmetic binds more than AND.
    assert!(matches!(expr("2 * 3 AND a"), Expr::And(_, _)));
    assert_eq!(
        unsupported("SELECT 1 LIMIT 1 + 1"),
        "a LIMIT or OFFSET that is not an integer constant"
    );
    assert_eq!(syntax("SELECT 1 +"), "incomplete input");
}

#[test]
fn bit_and_concat_operator_order() {
    let bin = |op, l, r| Expr::Binary(op, Box::new(l), Box::new(r));
    let a = || col("a");
    let b = || col("b");
    let c = || col("c");
    // `||` binds more than `*`.
    assert_eq!(
        expr("a * b || c"),
        bin(BinaryOp::Mul, a(), bin(BinaryOp::Concat, b(), c()))
    );
    assert_eq!(
        expr("a || b || c"),
        bin(BinaryOp::Concat, bin(BinaryOp::Concat, a(), b()), c())
    );
    // The bit operators bind less than `+`, and more than `<`.
    assert_eq!(
        expr("a & b + c"),
        bin(BinaryOp::BitAnd, a(), bin(BinaryOp::Add, b(), c()))
    );
    assert_eq!(
        expr("a + b & c"),
        bin(BinaryOp::BitAnd, bin(BinaryOp::Add, a(), b()), c())
    );
    assert_eq!(
        expr("a < b & c"),
        cmp(CompareOp::Lt, a(), bin(BinaryOp::BitAnd, b(), c()))
    );
    assert_eq!(
        expr("a & b < c"),
        cmp(CompareOp::Lt, bin(BinaryOp::BitAnd, a(), b()), c())
    );
    assert_eq!(
        expr("a = b | c"),
        cmp(CompareOp::Eq, a(), bin(BinaryOp::BitOr, b(), c()))
    );
    // One level, from left to right.
    assert_eq!(
        expr("a | b & c"),
        bin(BinaryOp::BitAnd, bin(BinaryOp::BitOr, a(), b()), c())
    );
    assert_eq!(
        expr("a << b >> c"),
        bin(
            BinaryOp::ShiftRight,
            bin(BinaryOp::ShiftLeft, a(), b()),
            c()
        )
    );
    // The prefix `~` is a sign: it binds more than `||`.
    assert_eq!(
        expr("~a || b"),
        bin(BinaryOp::Concat, Expr::BitNot(Box::new(a())), b())
    );
    assert_eq!(
        expr("~ -a"),
        Expr::BitNot(Box::new(Expr::Negate(Box::new(a()))))
    );
    assert_eq!(
        expr("~~a"),
        Expr::BitNot(Box::new(Expr::BitNot(Box::new(a()))))
    );
    assert_eq!(syntax("SELECT a ||"), "incomplete input");
    assert_eq!(syntax("SELECT ~"), "incomplete input");
}

#[test]
fn comparisons() {
    let ops = [
        ("=", CompareOp::Eq),
        ("==", CompareOp::Eq),
        ("!=", CompareOp::Ne),
        ("<>", CompareOp::Ne),
        ("<", CompareOp::Lt),
        ("<=", CompareOp::Le),
        (">", CompareOp::Gt),
        (">=", CompareOp::Ge),
        ("IS", CompareOp::Is),
        ("is not", CompareOp::IsNot),
    ];
    for (text, op) in ops {
        assert_eq!(
            expr(&format!("a {text} 1")),
            cmp(op, col("a"), int(1)),
            "{text}"
        );
    }
    let null = || Expr::Literal(Value::Null);
    assert_eq!(expr("a IS NULL"), cmp(CompareOp::Is, col("a"), null()));
    assert_eq!(expr("a ISNULL"), cmp(CompareOp::Is, col("a"), null()));
    assert_eq!(
        expr("a IS NOT NULL"),
        cmp(CompareOp::IsNot, col("a"), null())
    );
    assert_eq!(expr("a NOTNULL"), cmp(CompareOp::IsNot, col("a"), null()));
    assert_eq!(expr("a NOT NULL"), cmp(CompareOp::IsNot, col("a"), null()));
}

#[test]
fn the_operator_order() {
    let and = |l, r| Expr::And(Box::new(l), Box::new(r));
    let or = |l, r| Expr::Or(Box::new(l), Box::new(r));
    let not = |e| Expr::Not(Box::new(e));
    // AND binds more than OR.
    assert_eq!(expr("a OR b AND c"), or(col("a"), and(col("b"), col("c"))));
    assert_eq!(
        expr("a AND b OR c OR d"),
        or(or(and(col("a"), col("b")), col("c")), col("d"))
    );
    assert_eq!(
        expr("(a OR b) AND c"),
        and(or(col("a"), col("b")), col("c"))
    );
    // NOT binds more than AND and less than a comparison.
    assert_eq!(
        expr("NOT a = 1 AND NOT NOT b"),
        and(
            not(cmp(CompareOp::Eq, col("a"), int(1))),
            not(not(col("b")))
        )
    );
    // The order group binds more than the equality group.
    assert_eq!(
        expr("a = b < c"),
        cmp(
            CompareOp::Eq,
            col("a"),
            cmp(CompareOp::Lt, col("b"), col("c"))
        )
    );
    assert_eq!(
        expr("a < b = c"),
        cmp(
            CompareOp::Eq,
            cmp(CompareOp::Lt, col("a"), col("b")),
            col("c")
        )
    );
    // Operators of one group go from left to right.
    assert_eq!(
        expr("a = b != c"),
        cmp(
            CompareOp::Ne,
            cmp(CompareOp::Eq, col("a"), col("b")),
            col("c")
        )
    );
    assert_eq!(
        expr("a < b >= c"),
        cmp(
            CompareOp::Ge,
            cmp(CompareOp::Lt, col("a"), col("b")),
            col("c")
        )
    );
    assert_eq!(
        expr("a = NOT b"),
        cmp(CompareOp::Eq, col("a"), not(col("b")))
    );
}

#[test]
fn insert_statements() {
    let got = one("INSERT INTO t (a, \"b c\") VALUES (1, 'x'), (-2, NULL)");
    let want = Insert {
        table: "t".into(),
        columns: Some(vec!["a".into(), "b c".into()]),
        rows: vec![
            vec![int(1), Expr::Literal(Value::Text("x".into()))],
            vec![int(-2), Expr::Literal(Value::Null)],
        ],
    };
    assert_eq!(got, Statement::Insert(want));
    let got = one("insert into t values (1)");
    let want = Insert {
        table: "t".into(),
        columns: None,
        rows: vec![vec![int(1)]],
    };
    assert_eq!(got, Statement::Insert(want));
    let got = one("INSERT INTO t DEFAULT VALUES");
    let want = Insert {
        table: "t".into(),
        columns: Some(Vec::new()),
        rows: vec![Vec::new()],
    };
    assert_eq!(got, Statement::Insert(want));
}

#[test]
fn delete_and_update_statements() {
    let condition = || Some(cmp(CompareOp::Gt, col("a"), int(1)));
    assert_eq!(
        one("DELETE FROM t WHERE a > 1"),
        Statement::Delete(Delete {
            table: "t".into(),
            where_clause: condition()
        })
    );
    assert_eq!(
        one("delete from t"),
        Statement::Delete(Delete {
            table: "t".into(),
            where_clause: None
        })
    );
    assert_eq!(
        one("UPDATE t SET a = 1, b = a WHERE a > 1"),
        Statement::Update(Update {
            table: "t".into(),
            assignments: vec![("a".into(), int(1)), ("b".into(), col("a"))],
            where_clause: condition(),
        })
    );
}

#[test]
fn transaction_statements() {
    for sql in [
        "BEGIN",
        "begin transaction",
        "BEGIN DEFERRED",
        "BEGIN IMMEDIATE TRANSACTION",
    ] {
        assert_eq!(one(sql), Statement::Begin, "{sql}");
    }
    assert_eq!(one("BEGIN EXCLUSIVE"), Statement::Begin);
    for sql in ["COMMIT", "END", "commit transaction", "END TRANSACTION"] {
        assert_eq!(one(sql), Statement::Commit, "{sql}");
    }
    for sql in ["ROLLBACK", "rollback transaction"] {
        assert_eq!(one(sql), Statement::Rollback, "{sql}");
    }
}

#[test]
fn several_statements() {
    let sql = " ; BEGIN;; SELECT 1 ; -- note\n COMMIT ; ";
    assert_eq!(parse(sql).unwrap().len(), 3);
    assert_eq!(parse("").unwrap(), Vec::new());
    assert_eq!(parse(" /* only a comment */ ").unwrap(), Vec::new());
    // The statements are parsed one at a time.
    let (first, next) = parse_statement("BEGIN; nonsense", 0).unwrap().unwrap();
    assert_eq!((first, next), (Statement::Begin, 6));
    assert!(parse_statement("BEGIN; nonsense", next).is_err());
    assert_eq!(parse_statement("BEGIN;", 6).unwrap(), None);
}

fn aggregate(func: AggregateFunc, arg: Option<Expr>) -> Expr {
    Expr::Aggregate {
        func,
        arg: arg.map(Box::new),
    }
}

fn column_a() -> Expr {
    Expr::Column {
        table: None,
        name: "a".into(),
    }
}

#[test]
fn aggregate_calls_parse() {
    let items =
        select("SELECT count(*), count(a), SUM(a), total(a), avg(a), min(a), MAX(a) FROM t")
            .columns;
    let exprs: Vec<Expr> = items
        .into_iter()
        .map(|item| match item {
            ResultColumn::Expr { expr, .. } => expr,
            ResultColumn::Star => panic!("a star"),
        })
        .collect();
    let a = column_a;
    assert_eq!(
        exprs,
        vec![
            aggregate(AggregateFunc::Count, None),
            aggregate(AggregateFunc::Count, Some(a())),
            aggregate(AggregateFunc::Sum, Some(a())),
            aggregate(AggregateFunc::Total, Some(a())),
            aggregate(AggregateFunc::Avg, Some(a())),
            aggregate(AggregateFunc::Min, Some(a())),
            aggregate(AggregateFunc::Max, Some(a())),
        ]
    );
    assert_eq!(
        expr("count(a) + 1"),
        Expr::Binary(
            BinaryOp::Add,
            Box::new(aggregate(AggregateFunc::Count, Some(a()))),
            Box::new(Expr::Literal(Value::Integer(1)))
        )
    );
    assert_eq!(expr("count()"), aggregate(AggregateFunc::Count, None));
}

#[test]
fn select_distinct_sets_the_flag() {
    assert!(select("SELECT DISTINCT a FROM t").distinct);
    assert!(!select("SELECT ALL a FROM t").distinct);
    assert!(!select("SELECT a FROM t").distinct);
}

#[test]
fn distinct_and_all_together_are_a_syntax_error() {
    assert!(matches!(
        error("SELECT DISTINCT ALL a FROM t"),
        Error::Syntax(_)
    ));
}

/// The values of the literal result columns of `sql`.
fn literal_columns(sql: &str, params: &[Value]) -> Vec<Value> {
    let (statement, _) = parse_statement_with(sql, 0, params).unwrap().unwrap();
    let Statement::Select(select) = statement else {
        panic!("not a SELECT: {sql}")
    };
    select
        .columns
        .iter()
        .map(|column| match column {
            ResultColumn::Expr {
                expr: Expr::Literal(value),
                ..
            } => value.clone(),
            other => panic!("not a literal: {other:?}"),
        })
        .collect()
}

#[test]
fn parameters_get_numbers_and_values() {
    // `?` takes the next number, `?NNN` sets it, a name takes the next
    // number and the same name is the same number.
    let params = [
        Value::Integer(10),
        Value::Integer(20),
        Value::Text("t".into()),
    ];
    assert_eq!(
        literal_columns("SELECT ?, ?3, ?, :x, @x, $y, ?1, :x", &params),
        [
            Value::Integer(10),
            Value::Text("t".into()),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Integer(10),
            Value::Null,
        ]
    );
    // Without values every parameter is NULL, and `parse` has no values.
    assert_eq!(literal_columns("SELECT ?", &[]), [Value::Null]);
    assert_eq!(parse("SELECT ?").unwrap().len(), 1);
    assert!(matches!(
        error("SELECT ?0"),
        Error::Sql(m) if m == "variable number must be between ?1 and ?32766"
    ));
    assert!(matches!(error("SELECT ?32767"), Error::Sql(_)));
    // A parameter is not allowed in `CREATE TABLE`, even with values.
    let create = parse_statement_with("CREATE TABLE t(a DEFAULT ?)", 0, &params);
    assert!(matches!(
        create,
        Err(Error::Unsupported(m)) if m == "a bound parameter"
    ));
}

#[test]
fn limit_reads_a_bound_value_like_the_reference() {
    let limit = |value: Value| parse_statement_with("SELECT 1 LIMIT ?", 0, &[value]).map(|_| ());
    for ok in [
        Value::Integer(3),
        Value::Real(2.0),
        Value::Real(-0.0),
        Value::Text("2".into()),
        Value::Text(" 2 ".into()),
        Value::Text("2.0".into()),
    ] {
        assert!(limit(ok.clone()).is_ok(), "{ok:?}");
    }
    for bad in [
        Value::Null,
        Value::Real(1.5),
        Value::Real(1e300),
        Value::Text(String::new()),
        Value::Text("2x".into()),
        Value::Blob(vec![0]),
    ] {
        match limit(bad.clone()) {
            Err(Error::Sql(m)) => assert_eq!(m, "datatype mismatch", "{bad:?}"),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    // A written constant follows the same rule.
    assert!(matches!(
        error("SELECT 1 LIMIT NULL"),
        Error::Sql(m) if m == "datatype mismatch"
    ));
    assert!(matches!(
        error("SELECT 1 LIMIT 1.5"),
        Error::Sql(m) if m == "datatype mismatch"
    ));
    // A value of an expression that is not one literal is still unsupported.
    assert!(matches!(
        error("SELECT 1 LIMIT ? + 1"),
        Error::Unsupported(_)
    ));
}
