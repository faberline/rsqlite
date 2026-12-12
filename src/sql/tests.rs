//! Tests of the parser: the statements and the expressions.

use super::ast::SUBQUERY_NAME;
use super::parser::{parse_statement_temp, parse_statement_with};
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
        with: None,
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
                schema: SchemaName::Unspecified,
                name: "t".into(),
                alias: None,
                subquery: None,
            },
            joins: vec![],
        }),
        where_clause: Some(cmp(CompareOp::Eq, col("a"), int(1))),
        group_by: Vec::new(),
        having: None,
        order_by: vec![term("a", true), term("b", false), term("c", false)],
        limit: Some(10),
        offset: 2,
        rows_only: false,
    };
    assert_eq!(got, want);
}

fn table_ref(name: &str, alias: Option<&str>) -> TableRef {
    TableRef {
        schema: SchemaName::Unspecified,
        name: name.into(),
        alias: alias.map(Into::into),
        subquery: None,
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
    assert_eq!(expr("+a"), Expr::Plus(Box::new(col("a"))));
    assert_eq!(expr("+'a'"), Expr::Literal(Value::Text("a".into())));
    assert_eq!(
        expr("- -a"),
        Expr::Negate(Box::new(Expr::Negate(Box::new(col("a")))))
    );
    assert_eq!(syntax("SELECT -"), "incomplete input");
}

#[test]
fn a_plus_sign_stays_before_an_expression_with_an_affinity() {
    let plus = |inner: Expr| Expr::Plus(Box::new(inner));
    assert_eq!(expr("+(a)"), plus(col("a")));
    assert_eq!(expr("(+a)"), plus(col("a")));
    assert_eq!(expr("+ +a"), plus(col("a")));
    assert_eq!(expr("+(+(a))"), plus(col("a")));
    assert_eq!(expr("-+a"), Expr::Negate(Box::new(plus(col("a")))));
    assert!(
        matches!(expr("+CAST(a AS TEXT)"), Expr::Plus(inner) if matches!(*inner, Expr::Cast { .. }))
    );
    assert!(
        matches!(expr("+(SELECT 1)"), Expr::Plus(inner) if matches!(*inner, Expr::Subquery(_)))
    );
    // Another expression has no affinity, so the `+` has no effect.
    assert_eq!(expr("+abs(a)"), expr("abs(a)"));
    assert_eq!(expr("+(a + 1)"), expr("a + 1"));
    assert_eq!(expr("+(a = 1)"), expr("a = 1"));
}

#[test]
fn and_and_or_keep_a_sign_before_an_integer() {
    let plus = |i: i64| Expr::Plus(Box::new(int(i)));
    let and = |l: Expr, r: Expr| Expr::And(Box::new(l), Box::new(r));
    let or = |l: Expr, r: Expr| Expr::Or(Box::new(l), Box::new(r));
    // A plain number stays a plain number, in brackets too.
    assert_eq!(expr("a AND 0"), and(col("a"), int(0)));
    assert_eq!(expr("a AND (0)"), and(col("a"), int(0)));
    assert_eq!(expr("0 OR a"), or(int(0), col("a")));
    // A number that a sign made has the `+`, on each side and in brackets.
    assert_eq!(expr("a AND +0"), and(col("a"), plus(0)));
    assert_eq!(expr("a AND -0"), and(col("a"), plus(0)));
    assert_eq!(expr("a AND (+0)"), and(col("a"), plus(0)));
    assert_eq!(expr("+0 AND a"), and(plus(0), col("a")));
    assert_eq!(expr("a OR -1"), or(col("a"), plus(-1)));
    assert_eq!(expr("+1 OR a"), or(plus(1), col("a")));
    assert_eq!(
        expr("a AND +0 AND -0"),
        and(and(col("a"), plus(0)), plus(0))
    );
    // The `+` is only in the operand of `AND` and `OR`.
    assert_eq!(expr("+0"), int(0));
    assert_eq!(expr("a = +0"), cmp(CompareOp::Eq, col("a"), int(0)));
    assert_eq!(
        expr("a AND +0 + 1"),
        and(
            col("a"),
            Expr::Binary(BinaryOp::Add, Box::new(int(0)), Box::new(int(1)))
        )
    );
}

#[test]
fn the_smallest_integer_behind_signs_and_brackets() {
    let smallest = int(i64::MIN);
    for text in [
        "-9223372036854775808",
        "-(9223372036854775808)",
        "-(+9223372036854775808)",
        "-+9223372036854775808",
        "-((( 9223372036854775808 )))",
        "-+(+(9223372036854775808))",
        "+-9223372036854775808",
        "-(+ +9223372036854775808)",
    ] {
        assert_eq!(expr(text), smallest, "{text}");
    }
    // Two minus signs make a real: the integer has no negative.
    let real = Expr::Literal(Value::Real(9_223_372_036_854_775_808.0));
    for text in [
        "-(-9223372036854775808)",
        "- -9223372036854775808",
        "-+-9223372036854775808",
    ] {
        assert_eq!(expr(text), real, "{text}");
    }
    // A sign that is not a minus, and a number that is more than the number.
    assert_eq!(expr("+9223372036854775808"), real);
    assert_eq!(
        expr("~-9223372036854775808"),
        Expr::BitNot(Box::new(smallest))
    );
    assert_eq!(
        expr("-(9223372036854775808 + 0)"),
        Expr::Negate(Box::new(Expr::Binary(
            BinaryOp::Add,
            Box::new(real.clone()),
            Box::new(int(0))
        )))
    );
    assert!(parse("SELECT -(9223372036854775808").is_err());
    assert!(parse("SELECT -(9223372036854775808 1)").is_err());
}

fn smallest_hex() -> Expr {
    int(i64::MIN)
}

#[test]
fn a_minus_before_the_smallest_hex_number_is_an_error() {
    for text in [
        "-0x8000000000000000",
        "-(0x8000000000000000)",
        "-+0x8000000000000000",
        "+-0x8000000000000000",
        "-(+0x8000000000000000)",
        "- -0x8000000000000000",
        "-(-0x8000000000000000)",
        "-((0x8000000000000000))",
    ] {
        assert_eq!(
            syntax(&format!("SELECT {text}")),
            "hex literal too big: -0x8000000000000000",
            "{text}"
        );
    }
    assert_eq!(expr("0x8000000000000000"), int(i64::MIN));
    assert_eq!(
        expr("1 - 0x8000000000000000"),
        Expr::Binary(BinaryOp::Sub, Box::new(int(1)), Box::new(smallest_hex()))
    );
    assert_eq!(expr("-0x7fffffffffffffff"), int(i64::MIN + 1));
}

#[test]
fn is_true_and_is_false_need_the_bare_word() {
    let truth = |negated: bool, truth: bool| Expr::IsTruth {
        negated,
        value: Box::new(col("a")),
        truth,
    };
    assert_eq!(expr("a IS TRUE"), truth(false, true));
    assert_eq!(expr("a IS NOT TRUE"), truth(true, true));
    assert_eq!(expr("a IS FALSE"), truth(false, false));
    assert_eq!(expr("a IS NOT false"), truth(true, false));
    assert_eq!(expr("a IS (TRUE)"), truth(false, true));
    assert_eq!(expr("a IS ((FALSE))"), truth(false, false));
    // The word with anything else around it is a number.
    let is_int = |i: i64| cmp(CompareOp::Is, col("a"), int(i));
    assert_eq!(expr("a IS +TRUE"), is_int(1));
    assert_eq!(
        expr("a IS (TRUE AND 1)"),
        cmp(CompareOp::Is, col("a"), expr("TRUE AND 1"))
    );
    assert!(parse("SELECT 1 IS (TRUE").is_err());
    assert_eq!(
        expr("a IS TRUE + 0"),
        cmp(CompareOp::Is, col("a"), expr("TRUE + 0"))
    );
    assert_eq!(expr("a = TRUE"), cmp(CompareOp::Eq, col("a"), int(1)));
    assert_eq!(expr("TRUE IS a"), cmp(CompareOp::Is, int(1), col("a")));
    assert_eq!(expr("a IS 1"), is_int(1));
    // A quoted word is a name.
    assert_eq!(
        expr("a IS \"TRUE\""),
        cmp(CompareOp::Is, col("a"), col("TRUE"))
    );
    assert_eq!(
        unsupported("SELECT 1 IS NOT DISTINCT FROM TRUE"),
        "IS DISTINCT FROM"
    );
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

/// The value of each result column of `sql`, which must be a literal, with
/// the values `params` for the parameters.
fn literals_with(sql: &str, params: &[Value]) -> Vec<Value> {
    let (statement, _) = parse_statement_with(sql, 0, params).unwrap().unwrap();
    let Statement::Select(select) = statement else {
        panic!("not a SELECT: {sql}");
    };
    select
        .columns
        .into_iter()
        .map(|column| match column {
            ResultColumn::Expr {
                expr: Expr::Literal(value),
                ..
            } => value,
            other => panic!("not a literal: {other:?}"),
        })
        .collect()
}

#[test]
fn parameters_get_numbers_and_values() {
    let params = [
        Value::Integer(10),
        Value::Integer(20),
        Value::Text("t".into()),
    ];
    // `?` takes the next number after the largest one so far. A name
    // gets its own number, and `:x` and `@x` are two names.
    assert_eq!(
        literals_with("SELECT ?, ?3, ?, :x, @x, $y, ?1", &params),
        [
            Value::Integer(10),
            Value::Text("t".into()),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Integer(10),
        ]
    );
    // A number with no value is NULL, and so is every parameter of `parse`.
    assert_eq!(literals_with("SELECT ?2", &params[..1]), [Value::Null]);
    assert_eq!(literals_with("SELECT ?", &[]), [Value::Null]);
    assert_eq!(parse("SELECT ?").unwrap().len(), 1);
    assert_eq!(
        literals_with("SELECT ?", &[Value::Real(f64::NAN)]),
        [Value::Null]
    );
    match error("SELECT ?0") {
        Error::Sql(message) => {
            assert_eq!(message, "variable number must be between ?1 and ?32766");
        }
        other => panic!("not an SQL error: {other:?}"),
    }
    assert!(parse("SELECT ?32766").is_ok());
    assert!(parse("SELECT ?32767").is_err());
    // A parameter in CREATE TABLE is not supported.
    assert_eq!(
        unsupported("CREATE TABLE t(a DEFAULT ?)"),
        "a bound parameter"
    );
}

#[test]
fn limit_reads_a_bound_value_like_the_reference() {
    let whole = [
        Value::Integer(3),
        Value::Real(2.0),
        Value::Real(-0.0),
        Value::Text("2".into()),
        Value::Text(" 2 ".into()),
        Value::Text("2.0".into()),
    ];
    for value in whole {
        assert!(
            parse_statement_with("SELECT 1 LIMIT ?", 0, std::slice::from_ref(&value)).is_ok(),
            "{value:?}"
        );
    }
    let refused = [
        Value::Null,
        Value::Real(1.5),
        Value::Real(1e300),
        Value::Text(String::new()),
        Value::Text("2x".into()),
        Value::Blob(vec![0]),
    ];
    for value in refused {
        match parse_statement_with("SELECT 1 LIMIT ?", 0, std::slice::from_ref(&value)) {
            Err(Error::Sql(message)) => assert_eq!(message, "datatype mismatch", "{value:?}"),
            other => panic!("{value:?}: {other:?}"),
        }
    }
    assert_eq!(
        unsupported("SELECT 1 LIMIT 1 + 1"),
        "a LIMIT or OFFSET that is not an integer constant"
    );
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
        schema: SchemaName::Unspecified,
        table: "t".into(),
        columns: Some(vec!["a".into(), "b c".into()]),
        source: InsertSource::Values(vec![
            vec![int(1), Expr::Literal(Value::Text("x".into()))],
            vec![int(-2), Expr::Literal(Value::Null)],
        ]),
        conflict: None,
        upserts: Vec::new(),
        returning: None,
    };
    assert_eq!(got, Statement::Insert(want));
    let got = one("insert into t values (1)");
    let want = Insert {
        schema: SchemaName::Unspecified,
        table: "t".into(),
        columns: None,
        source: InsertSource::Values(vec![vec![int(1)]]),
        conflict: None,
        upserts: Vec::new(),
        returning: None,
    };
    assert_eq!(got, Statement::Insert(want));
    let got = one("INSERT INTO t DEFAULT VALUES");
    let want = Insert {
        schema: SchemaName::Unspecified,
        table: "t".into(),
        columns: Some(Vec::new()),
        source: InsertSource::Values(vec![Vec::new()]),
        conflict: None,
        upserts: Vec::new(),
        returning: None,
    };
    assert_eq!(got, Statement::Insert(want));
}

#[test]
fn insert_or_actions_parse() {
    let replace = one("INSERT OR REPLACE INTO t VALUES (1)");
    assert_eq!(replace, one("REPLACE INTO t VALUES (1)"));
    let Statement::Insert(insert) = replace else {
        panic!()
    };
    assert_eq!(insert.conflict, Some(ConflictAction::Replace));
    let actions = [
        ("ABORT", ConflictAction::Abort),
        ("FAIL", ConflictAction::Fail),
        ("IGNORE", ConflictAction::Ignore),
        ("ROLLBACK", ConflictAction::Rollback),
    ];
    for (word, action) in actions {
        let Statement::Insert(insert) = one(&format!("INSERT OR {word} INTO t VALUES (1)")) else {
            panic!()
        };
        assert_eq!(insert.conflict, Some(action));
    }
    let Statement::Insert(plain) = one("INSERT INTO t VALUES (1)") else {
        panic!()
    };
    assert_eq!(plain.conflict, None);
    assert!(parse("INSERT OR BOGUS INTO t VALUES (1)").is_err());
}

#[test]
fn insert_select_statement() {
    let Statement::Select(sel) = one("SELECT 1") else {
        panic!()
    };
    let got = one("INSERT INTO t (a) SELECT 1");
    let want = Insert {
        schema: SchemaName::Unspecified,
        table: "t".into(),
        columns: Some(vec!["a".into()]),
        source: InsertSource::Select(Box::new(sel)),
        conflict: None,
        upserts: Vec::new(),
        returning: None,
    };
    assert_eq!(got, Statement::Insert(want));
    let Statement::Insert(insert) = one("INSERT INTO t SELECT a FROM u ORDER BY a LIMIT 2") else {
        panic!()
    };
    assert_eq!(insert.columns, None);
    let InsertSource::Select(select) = insert.source else {
        panic!()
    };
    assert_eq!(select.order_by.len(), 1);
    assert_eq!(select.limit, Some(2));
}

#[test]
fn delete_and_update_statements() {
    let condition = || Some(cmp(CompareOp::Gt, col("a"), int(1)));
    assert_eq!(
        one("DELETE FROM t WHERE a > 1"),
        Statement::Delete(Delete {
            schema: SchemaName::Unspecified,
            table: "t".into(),
            where_clause: condition(),
            returning: None,
        })
    );
    assert_eq!(
        one("delete from t"),
        Statement::Delete(Delete {
            schema: SchemaName::Unspecified,
            table: "t".into(),
            where_clause: None,
            returning: None,
        })
    );
    assert_eq!(
        one("UPDATE t SET a = 1, b = a WHERE a > 1"),
        Statement::Update(Update {
            schema: SchemaName::Unspecified,
            table: "t".into(),
            assignments: vec![("a".into(), int(1)), ("b".into(), col("a"))],
            where_clause: condition(),
            conflict: None,
            returning: None,
        })
    );
}

#[test]
fn update_or_actions_parse() {
    let actions = [
        ("REPLACE", ConflictAction::Replace),
        ("ABORT", ConflictAction::Abort),
        ("FAIL", ConflictAction::Fail),
        ("IGNORE", ConflictAction::Ignore),
        ("ROLLBACK", ConflictAction::Rollback),
    ];
    for (word, action) in actions {
        let Statement::Update(update) = one(&format!("UPDATE OR {word} t SET a = 1")) else {
            panic!()
        };
        assert_eq!(update.conflict, Some(action));
    }
    let Statement::Update(plain) = one("UPDATE t SET a = 1") else {
        panic!()
    };
    assert_eq!(plain.conflict, None);
    assert!(parse("UPDATE OR BOGUS t SET a = 1").is_err());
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
        distinct: false,
        separator: None,
    }
}

fn column_a() -> Expr {
    Expr::Column {
        table: None,
        name: "a".into(),
    }
}

#[test]
fn aggregate_distinct_and_group_concat_parse() {
    let a = column_a;
    let distinct = |func: AggregateFunc| Expr::Aggregate {
        func,
        arg: Some(Box::new(a())),
        distinct: true,
        separator: None,
    };
    assert_eq!(expr("count(DISTINCT a)"), distinct(AggregateFunc::Count));
    assert_eq!(expr("sum(DISTINCT a)"), distinct(AggregateFunc::Sum));
    assert_eq!(expr("total(DISTINCT a)"), distinct(AggregateFunc::Total));
    assert_eq!(expr("avg(DISTINCT a)"), distinct(AggregateFunc::Avg));
    assert_eq!(expr("min(DISTINCT a)"), distinct(AggregateFunc::Min));
    assert_eq!(expr("max(DISTINCT a)"), distinct(AggregateFunc::Max));
    assert_eq!(
        expr("group_concat(a)"),
        aggregate(AggregateFunc::GroupConcat, Some(a()))
    );
    assert_eq!(
        expr("group_concat(a, ';')"),
        Expr::Aggregate {
            func: AggregateFunc::GroupConcat,
            arg: Some(Box::new(a())),
            distinct: false,
            separator: Some(Box::new(Expr::Literal(Value::Text(";".into())))),
        }
    );
    assert_eq!(
        expr("group_concat(DISTINCT a)"),
        Expr::Aggregate {
            func: AggregateFunc::GroupConcat,
            arg: Some(Box::new(a())),
            distinct: true,
            separator: None,
        }
    );
    assert_eq!(
        expr("GROUP_CONCAT(a, a)"),
        Expr::Aggregate {
            func: AggregateFunc::GroupConcat,
            arg: Some(Box::new(a())),
            distinct: false,
            separator: Some(Box::new(a())),
        }
    );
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
fn group_by_is_parsed() {
    assert_eq!(
        select("select a, b from t where a > 1 group by a, b + 1 order by a").group_by,
        vec![
            col("a"),
            Expr::Binary(BinaryOp::Add, Box::new(col("b")), Box::new(int(1))),
        ]
    );
    assert!(select("select 1").group_by.is_empty());
    assert!(matches!(error("select a from t group a"), Error::Syntax(_)));
}

#[test]
fn having_is_parsed() {
    let got = select("SELECT a, count(*) FROM t GROUP BY a HAVING count(*) > 1 ORDER BY a");
    assert_eq!(
        got.having,
        Some(cmp(
            CompareOp::Gt,
            aggregate(AggregateFunc::Count, None),
            int(1)
        ))
    );
    assert!(select("select a from t group by a").having.is_none());
    assert!(select("select count(*) from t having count(*) > 0")
        .group_by
        .is_empty());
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

fn text(s: &str) -> Expr {
    Expr::Literal(Value::Text(s.into()))
}

fn pat(op: PatternOp, negated: bool, value: Expr, pattern: Expr, escape: Option<Expr>) -> Expr {
    Expr::Pattern {
        op,
        negated,
        value: Box::new(value),
        pattern: Box::new(pattern),
        escape: escape.map(Box::new),
    }
}

#[test]
fn pattern_operators() {
    let like =
        |negated, value, pattern, escape| pat(PatternOp::Like, negated, value, pattern, escape);
    let glob = |negated, value, pattern| pat(PatternOp::Glob, negated, value, pattern, None);
    assert_eq!(expr("a LIKE 'x%'"), like(false, col("a"), text("x%"), None));
    assert_eq!(expr("a like 'x%'"), like(false, col("a"), text("x%"), None));
    assert_eq!(
        expr("a NOT LIKE 'x%'"),
        like(true, col("a"), text("x%"), None)
    );
    assert_eq!(
        expr("a LIKE 'x' ESCAPE '!'"),
        like(false, col("a"), text("x"), Some(text("!")))
    );
    assert_eq!(
        expr("a NOT LIKE 'x' ESCAPE '!'"),
        like(true, col("a"), text("x"), Some(text("!")))
    );
    assert_eq!(expr("a GLOB 'x*'"), glob(false, col("a"), text("x*")));
    assert_eq!(expr("a NOT GLOB 'x*'"), glob(true, col("a"), text("x*")));
    // The operators have the level of `=`, and go from left to right.
    assert_eq!(
        expr("a LIKE 'x' = 1"),
        cmp(
            CompareOp::Eq,
            like(false, col("a"), text("x"), None),
            int(1)
        )
    );
    assert_eq!(
        expr("NOT a LIKE 'x'"),
        Expr::Not(Box::new(like(false, col("a"), text("x"), None)))
    );
    assert_eq!(
        expr("a + 1 LIKE 'x'"),
        like(
            false,
            Expr::Binary(BinaryOp::Add, Box::new(col("a")), Box::new(int(1))),
            text("x"),
            None
        )
    );
    assert_eq!(
        expr("a LIKE 'x' || 'y'"),
        like(
            false,
            col("a"),
            Expr::Binary(BinaryOp::Concat, Box::new(text("x")), Box::new(text("y"))),
            None
        )
    );
    assert_eq!(
        expr("a LIKE 'x' AND b"),
        Expr::And(
            Box::new(like(false, col("a"), text("x"), None)),
            Box::new(col("b"))
        )
    );
}

#[test]
fn pattern_operators_with_a_missing_operand_are_syntax_errors() {
    assert_eq!(syntax("SELECT 1 WHERE a LIKE"), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a NOT LIKE"), "incomplete input");
    assert_eq!(
        syntax("SELECT 1 WHERE a LIKE 'x' ESCAPE"),
        "incomplete input"
    );
    assert_eq!(
        syntax("SELECT 1 WHERE a GLOB 'x' ESCAPE 'y'"),
        "near \"ESCAPE\": syntax error"
    );
}

fn in_list(items: Vec<Expr>, negated: bool) -> Expr {
    Expr::InList {
        negated,
        value: Box::new(col("a")),
        list: items,
    }
}

fn between(negated: bool, low: Expr, high: Expr) -> Expr {
    Expr::Between {
        negated,
        value: Box::new(col("a")),
        low: Box::new(low),
        high: Box::new(high),
    }
}

#[test]
fn in_list_parses() {
    assert_eq!(expr("a IN (1, 2)"), in_list(vec![int(1), int(2)], false));
    assert_eq!(expr("a NOT IN (1)"), in_list(vec![int(1)], true));
    assert_eq!(expr("a IN ()"), in_list(vec![], false));
    let sum = Expr::Binary(BinaryOp::Add, Box::new(int(1)), Box::new(int(1)));
    assert_eq!(expr("a IN (1 + 1, b)"), in_list(vec![sum, col("b")], false));
    // `IN` is at the equality level: `a IN (1) = 1` compares the list result.
    assert_eq!(
        expr("a IN (1) = 1"),
        cmp(CompareOp::Eq, in_list(vec![int(1)], false), int(1))
    );
    assert_eq!(
        expr("NOT a IN (1)"),
        Expr::Not(Box::new(in_list(vec![int(1)], false)))
    );
}

#[test]
fn between_parses() {
    let range = || between(false, int(1), int(2));
    assert_eq!(expr("a BETWEEN 1 AND 2"), range());
    assert_eq!(expr("a NOT BETWEEN 1 AND 2"), between(true, int(1), int(2)));
    // The `AND` of `BETWEEN` is not the `AND` operator.
    assert_eq!(
        expr("a BETWEEN 1 AND 2 AND b"),
        Expr::And(Box::new(range()), Box::new(col("b")))
    );
    let sum = Expr::Binary(BinaryOp::Add, Box::new(int(1)), Box::new(int(1)));
    let less = cmp(CompareOp::Lt, int(3), int(4));
    assert_eq!(expr("a BETWEEN 1 + 1 AND 3 < 4"), between(false, sum, less));
}

#[test]
fn case_parses() {
    assert_eq!(
        expr("CASE WHEN a THEN 1 END"),
        Expr::Case {
            base: None,
            branches: vec![(col("a"), int(1))],
            otherwise: None,
        }
    );
    assert_eq!(
        expr("CASE a WHEN 1 THEN 2 WHEN 3 THEN 4 ELSE 5 END"),
        Expr::Case {
            base: Some(Box::new(col("a"))),
            branches: vec![(int(1), int(2)), (int(3), int(4))],
            otherwise: Some(Box::new(int(5))),
        }
    );
    assert_eq!(
        expr("case when 1 then 2 else 3 end"),
        Expr::Case {
            base: None,
            branches: vec![(int(1), int(2))],
            otherwise: Some(Box::new(int(3))),
        }
    );
}

#[test]
fn bad_case_and_in_are_syntax_errors() {
    for sql in [
        "SELECT CASE END",
        "SELECT CASE 1 END",
        "SELECT CASE WHEN 1 END",
        "SELECT CASE WHEN 1 THEN 2",
        "SELECT 1 IN 2",
        "SELECT 1 IN (1",
        "SELECT 1 BETWEEN 2",
        "SELECT 1 BETWEEN 2 3",
        "SELECT 1 IN (WITH x AS (SELECT 1))",
        "SELECT 1 IN (VALUES 1)",
        "SELECT EXISTS (1)",
    ] {
        assert!(matches!(error(sql), Error::Syntax(_)), "{sql}");
    }
}

#[test]
fn cast_parses_a_type_name() {
    let cast = |affinity| Expr::Cast {
        value: Box::new(col("a")),
        affinity,
    };
    assert_eq!(expr("CAST(a AS INTEGER)"), cast(Affinity::Integer));
    assert_eq!(expr("cast(a as varchar(10))"), cast(Affinity::Text));
    assert_eq!(expr("CAST(a AS DOUBLE PRECISION)"), cast(Affinity::Real));
    assert_eq!(expr("CAST(a AS NUMERIC(10, 2))"), cast(Affinity::Numeric));
    assert_eq!(expr("CAST(a AS BLOB)"), cast(Affinity::Blob));
    assert_eq!(expr("CAST(a AS UNSIGNED BIG INT)"), cast(Affinity::Integer));
    assert_eq!(expr("CAST(a AS foo)"), cast(Affinity::Numeric));
}

#[test]
fn cast_nests_and_takes_an_expression() {
    assert_eq!(
        expr("CAST(a + 1 AS TEXT)"),
        Expr::Cast {
            value: Box::new(Expr::Binary(
                BinaryOp::Add,
                Box::new(col("a")),
                Box::new(int(1)),
            )),
            affinity: Affinity::Text,
        }
    );
    assert_eq!(
        expr("CAST(CAST(a AS TEXT) AS INTEGER)"),
        Expr::Cast {
            value: Box::new(Expr::Cast {
                value: Box::new(col("a")),
                affinity: Affinity::Text,
            }),
            affinity: Affinity::Integer,
        }
    );
}

#[test]
fn cast_errors() {
    assert_eq!(syntax("SELECT CAST(a)"), "near \")\": syntax error");
    assert_eq!(
        expr("CAST(a AS )"),
        Expr::Cast {
            value: Box::new(col("a")),
            affinity: Affinity::Numeric,
        }
    );
    assert_eq!(syntax("SELECT CAST(a AS INTEGER"), "incomplete input");
    assert!(syntax("SELECT CAST(a AS VARCHAR(x))").starts_with("near \"x\""));
    assert_eq!(
        expr("CAST(a AS DECIMAL(+5, -2))"),
        Expr::Cast {
            value: Box::new(col("a")),
            affinity: Affinity::Numeric,
        }
    );
}

#[test]
fn function_calls_parse() {
    let lit = |i| Expr::Literal(Value::Integer(i));
    let call = |name: &str, args: Vec<Expr>| Expr::Function {
        name: name.into(),
        args,
    };
    assert_eq!(expr("abs(1)"), call("abs", vec![lit(1)]));
    assert_eq!(
        expr("coalesce(1, 2)"),
        call("coalesce", vec![lit(1), lit(2)])
    );
    assert_eq!(
        expr("abs(abs(1))"),
        call("abs", vec![call("abs", vec![lit(1)])])
    );
    assert_eq!(expr("ABS(1)"), call("ABS", vec![lit(1)]));
    assert_eq!(
        expr("abs(a + 1)"),
        call(
            "abs",
            vec![Expr::Binary(
                BinaryOp::Add,
                Box::new(col("a")),
                Box::new(int(1))
            )]
        )
    );
}

#[test]
fn min_and_max_with_many_arguments_are_scalar_calls() {
    let lit = |i| Expr::Literal(Value::Integer(i));
    let call = |name: &str, args: Vec<Expr>| Expr::Function {
        name: name.into(),
        args,
    };
    assert_eq!(expr("min(1, 2)"), call("min", vec![lit(1), lit(2)]));
    assert_eq!(
        expr("max(a, b, c)"),
        call("max", vec![col("a"), col("b"), col("c")])
    );
    // One argument stays an aggregate.
    assert_eq!(
        expr("min(a)"),
        Expr::Aggregate {
            func: AggregateFunc::Min,
            arg: Some(Box::new(col("a"))),
            distinct: false,
            separator: None,
        }
    );
}

#[test]
fn function_call_errors() {
    let message = |sql: &str| match error(sql) {
        Error::Sql(message) => message,
        other => panic!("{sql}: {other:?}"),
    };
    assert_eq!(
        message("SELECT abs()"),
        "wrong number of arguments to function abs()"
    );
    assert_eq!(
        message("SELECT ABS()"),
        "wrong number of arguments to function ABS()"
    );
    assert_eq!(
        message("SELECT abs(1, 2)"),
        "wrong number of arguments to function abs()"
    );
    assert_eq!(
        message("SELECT ifnull(1)"),
        "wrong number of arguments to function ifnull()"
    );
    assert_eq!(
        message("SELECT coalesce(1)"),
        "wrong number of arguments to function coalesce()"
    );
    assert_eq!(message("SELECT foo(1)"), "no such function: foo");
    assert_eq!(message("SELECT Foo(1)"), "no such function: Foo");
}

#[test]
fn a_table_name_can_start_with_main() {
    let pairs = [
        ("SELECT a FROM main.t", "SELECT a FROM t"),
        ("SELECT a FROM MAIN.t", "SELECT a FROM t"),
        ("SELECT a FROM \"main\".t", "SELECT a FROM t"),
        ("INSERT INTO main.t VALUES (1)", "INSERT INTO t VALUES (1)"),
        ("UPDATE main.t SET a = 1", "UPDATE t SET a = 1"),
        ("DELETE FROM main.t", "DELETE FROM t"),
        ("CREATE TABLE main.t(a)", "CREATE TABLE t(a)"),
        ("DROP TABLE main.t", "DROP TABLE t"),
    ];
    for (with_main, plain) in pairs {
        // The only difference is the schema name, which `main` records.
        let plain = format!("{:?}", parse(plain).unwrap());
        assert_eq!(
            format!("{:?}", parse(with_main).unwrap()),
            plain.replace("schema: Unspecified", "schema: Main"),
            "{with_main}"
        );
    }
    // The index keeps its own SQL text, which the reference refuses anyway;
    // the table of the index is `t`.
    match one("CREATE INDEX i ON main.t(a)") {
        Statement::CreateIndex(index) => assert_eq!(index.table, "t"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unknown_schema_name_is_an_error() {
    assert_eq!(
        error("SELECT * FROM nosuch.t").to_string(),
        "no such table: nosuch.t"
    );
    assert_eq!(
        error("INSERT INTO x.t VALUES (1)").to_string(),
        "no such table: x.t"
    );
    assert_eq!(
        error("DROP TABLE \"a b\".t").to_string(),
        "no such table: a b.t"
    );
    assert_eq!(
        error("CREATE TABLE nosuch.u(a)").to_string(),
        "unknown database nosuch"
    );
}

#[test]
fn temp_and_main_give_the_schema() {
    for (sql, want) in [
        ("SELECT * FROM temp.t", SchemaName::Temp),
        ("SELECT * FROM TEMPORARY.t", SchemaName::Temp),
        ("SELECT * FROM main.t", SchemaName::Main),
        ("SELECT * FROM t", SchemaName::Unspecified),
    ] {
        let from = select(sql).from.unwrap().first;
        assert_eq!(from.schema, want, "{sql}");
        assert_eq!(from.name, "t", "{sql}");
    }
}

#[test]
fn each_statement_records_the_schema() {
    match one("INSERT INTO temp.t VALUES (1)") {
        Statement::Insert(i) => assert_eq!(i.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("DELETE FROM temp.t") {
        Statement::Delete(d) => assert_eq!(d.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("UPDATE temp.t SET a = 1") {
        Statement::Update(u) => assert_eq!(u.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("DROP TABLE temp.t") {
        Statement::DropTable(d) => assert_eq!(d.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("ALTER TABLE temp.t RENAME TO u") {
        Statement::AlterTable(a) => assert_eq!(a.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("ALTER TABLE temp.t ADD COLUMN b") {
        Statement::AlterTable(a) => assert_eq!(a.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("CREATE INDEX i ON temp.t(a)") {
        Statement::CreateIndex(c) => assert_eq!(c.schema, SchemaName::Temp),
        other => panic!("{other:?}"),
    }
    match one("DROP TABLE main.t") {
        Statement::DropTable(d) => assert_eq!(d.schema, SchemaName::Main),
        other => panic!("{other:?}"),
    }
}

#[test]
fn create_temp_table_gives_the_temp_schema() {
    for sql in [
        "CREATE TEMP TABLE t(a)",
        "CREATE TEMPORARY TABLE t(a)",
        "create temp table t(a)",
        "CREATE TABLE temp.t(a)",
    ] {
        match one(sql) {
            Statement::CreateTable(c) => {
                assert_eq!(c.schema, SchemaName::Temp, "{sql}");
                assert_eq!(c.name, "t", "{sql}");
                assert_eq!(c.sql, "CREATE TABLE t(a)", "{sql}");
            }
            other => panic!("{other:?}"),
        }
    }
    match one("CREATE TABLE t(a)") {
        Statement::CreateTable(c) => assert_eq!(c.schema, SchemaName::Unspecified),
        other => panic!("{other:?}"),
    }
    match one("CREATE TABLE main.t(a)") {
        Statement::CreateTable(c) => assert_eq!(c.schema, SchemaName::Main),
        other => panic!("{other:?}"),
    }
    assert!(parse("CREATE TEMP TABLE temp.t(a)").is_ok());
}

#[test]
fn a_temp_table_cannot_have_the_main_schema() {
    assert_eq!(
        error("CREATE TEMP TABLE main.t(a)").to_string(),
        "temporary table name must be unqualified"
    );
}

#[test]
fn parse_statement_temp_tells_the_temp_database() {
    for sql in [
        "SELECT * FROM temp.t",
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM temporary.t)",
        "INSERT INTO temp.t VALUES (1)",
        "CREATE TEMP TABLE t(a)",
        "CREATE VIEW v AS SELECT * FROM temp.t",
    ] {
        let (_, _, temp) = parse_statement_temp(sql, 0, &[]).unwrap().unwrap();
        assert!(temp, "{sql}");
    }
    for sql in [
        "SELECT * FROM main.t",
        "SELECT * FROM t",
        "CREATE TABLE t(a)",
        "CREATE TABLE main.t(a)",
    ] {
        let (_, _, temp) = parse_statement_temp(sql, 0, &[]).unwrap().unwrap();
        assert!(!temp, "{sql}");
    }
}

#[test]
fn main_before_a_missing_name_is_a_syntax_error() {
    assert!(matches!(error("SELECT * FROM main."), Error::Syntax(_)));
}

#[test]
fn vacuum_parses_with_or_without_a_semicolon() {
    assert_eq!(one("VACUUM"), Statement::Vacuum);
    assert_eq!(one("vacuum;"), Statement::Vacuum);
    assert_eq!(one("VACUUM ;"), Statement::Vacuum);
}

#[test]
fn pragma_without_a_value() {
    assert_eq!(
        one("PRAGMA journal_mode"),
        Statement::Pragma {
            name: "journal_mode".into(),
            value: None,
        }
    );
}

#[test]
fn pragma_with_a_value() {
    let with = |name: &str, value: &str| Statement::Pragma {
        name: name.into(),
        value: Some(value.into()),
    };
    assert_eq!(
        one("PRAGMA journal_mode = wal"),
        with("journal_mode", "wal")
    );
    assert_eq!(
        one("PRAGMA journal_mode = 'wal'"),
        with("journal_mode", "wal")
    );
    assert_eq!(one("PRAGMA journal_mode(wal)"), with("journal_mode", "wal"));
    assert_eq!(one("PRAGMA user_version = 3"), with("user_version", "3"));
    assert_eq!(one("pragma JOURNAL_MODE=WAL;"), with("JOURNAL_MODE", "WAL"));
    assert_eq!(
        one("PRAGMA user_version = 1.5"),
        with("user_version", "1.5")
    );
}

#[test]
fn pragma_syntax_errors() {
    assert!(parse("PRAGMA").is_err());
    assert!(parse("PRAGMA journal_mode =").is_err());
    assert!(parse("PRAGMA journal_mode(wal").is_err());
}

#[test]
fn a_create_view_is_parsed() {
    let sql = "CREATE VIEW IF NOT EXISTS v(a, b) AS SELECT x, y FROM t WHERE x > 1 ORDER BY y";
    let Statement::CreateView(create) = one(sql) else {
        panic!("not a CREATE VIEW");
    };
    assert_eq!(create.name, "v");
    assert!(create.if_not_exists);
    assert_eq!(create.columns, ["a", "b"]);
    assert!(create.select.from.is_some());
    assert_eq!(create.select.order_by.len(), 1);
    assert_eq!(
        create.sql,
        "CREATE VIEW v(a, b) AS SELECT x, y FROM t WHERE x > 1 ORDER BY y"
    );
}

#[test]
fn a_view_without_a_column_list() {
    let Statement::CreateView(create) = one("CREATE VIEW w AS SELECT 1") else {
        panic!("not a CREATE VIEW");
    };
    assert!(create.columns.is_empty());
    assert!(!create.if_not_exists);
    assert_eq!(create.sql, "CREATE VIEW w AS SELECT 1");
}

#[test]
fn drop_view_is_parsed() {
    let want = |if_exists| {
        Statement::DropView(DropView {
            name: "v".into(),
            if_exists,
        })
    };
    assert_eq!(one("DROP VIEW IF EXISTS v"), want(true));
    assert_eq!(one("DROP VIEW v;"), want(false));
}

#[test]
fn a_bad_create_view_is_an_error() {
    for sql in [
        "CREATE VIEW v",
        "CREATE VIEW v AS",
        "CREATE VIEW v() AS SELECT 1",
    ] {
        assert!(parse(sql).is_err(), "{sql}");
    }
    assert!(matches!(
        error("CREATE TEMP VIEW v AS SELECT 1"),
        Error::Unsupported(_)
    ));
}

#[test]
fn a_schema_name_before_a_view_name_is_unsupported() {
    for sql in ["CREATE VIEW main.v AS SELECT 1", "DROP VIEW main.v"] {
        match error(sql) {
            Error::Unsupported(message) => {
                assert_eq!(message, "a schema name before a view name", "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
}

fn compound(sql: &str) -> Compound {
    match one(sql) {
        Statement::Compound(compound) => compound,
        other => panic!("not a compound SELECT: {other:?}"),
    }
}

#[test]
fn a_compound_select_keeps_one_order_and_limit_for_the_whole_result() {
    let got = compound(
        "SELECT a FROM t UNION SELECT b FROM u UNION ALL SELECT 3 \
         INTERSECT SELECT 4 EXCEPT SELECT 5 ORDER BY 1 DESC LIMIT 2 OFFSET 1",
    );
    let ops: Vec<SetOp> = got.rest.iter().map(|(op, _)| *op).collect();
    assert_eq!(
        ops,
        [
            SetOp::Union,
            SetOp::UnionAll,
            SetOp::Intersect,
            SetOp::Except
        ]
    );
    assert_eq!(got.order_by.len(), 1);
    assert!(got.order_by[0].descending);
    assert_eq!(got.limit, Some(2));
    assert_eq!(got.offset, 1);
    assert!(got.first.order_by.is_empty());
    assert_eq!(got.first.limit, None);
    assert_eq!(got.first.offset, 0);
    assert!(got
        .rest
        .iter()
        .all(|(_, s)| s.order_by.is_empty() && s.limit.is_none()));
}

#[test]
fn a_select_without_an_operator_is_still_a_select() {
    let got = select("SELECT 1 ORDER BY 1 LIMIT 3");
    assert_eq!(got.order_by.len(), 1);
    assert_eq!(got.limit, Some(3));
}

#[test]
fn a_table_before_union_is_not_given_an_alias() {
    let got = compound("SELECT * FROM t UNION SELECT * FROM u");
    assert_eq!(got.first.from.unwrap().first.alias, None);
}

#[test]
fn a_compound_select_needs_a_select_after_its_operator() {
    assert!(parse("SELECT 1 UNION").is_err());
    assert!(parse("SELECT 1 UNION WITH x AS (SELECT 1) SELECT 1").is_err());
    let got = compound("SELECT 1 UNION ALL VALUES (1)");
    assert_eq!(got.rest[0].0, SetOp::UnionAll);
}

#[test]
fn subquery_expressions() {
    let Statement::Select(select) = one("SELECT (SELECT 1)") else {
        panic!("not a SELECT")
    };
    let ResultColumn::Expr { expr, .. } = &select.columns[0] else {
        panic!("not an expression")
    };
    assert!(matches!(expr, Expr::Subquery(_)));

    let Statement::Select(select) = one("SELECT EXISTS (SELECT 1)") else {
        panic!("not a SELECT")
    };
    let ResultColumn::Expr { expr, .. } = &select.columns[0] else {
        panic!("not an expression")
    };
    assert!(matches!(expr, Expr::Exists(_)));

    let Statement::Select(select) = one("SELECT NOT EXISTS (SELECT 1)") else {
        panic!("not a SELECT")
    };
    let ResultColumn::Expr { expr, .. } = &select.columns[0] else {
        panic!("not an expression")
    };
    assert!(matches!(expr, Expr::Not(inner) if matches!(**inner, Expr::Exists(_))));

    let Statement::Select(select) = one("SELECT (SELECT a FROM t ORDER BY a LIMIT 1) + 1") else {
        panic!("not a SELECT")
    };
    let ResultColumn::Expr { expr, .. } = &select.columns[0] else {
        panic!("not an expression")
    };
    assert!(matches!(
        expr,
        Expr::Binary(BinaryOp::Add, left, _) if matches!(**left, Expr::Subquery(_))
    ));
}

#[test]
fn in_select_parses() {
    for (sql, negated) in [
        ("a IN (SELECT 1)", false),
        ("a NOT IN (SELECT b FROM t ORDER BY b LIMIT 2)", true),
    ] {
        assert!(
            matches!(expr(sql), Expr::InSelect { negated: n, .. } if n == negated),
            "{sql}"
        );
    }
    let Expr::InSelect { select, .. } = expr("1 IN (VALUES (1))") else {
        panic!("not IN (SELECT ...)")
    };
    assert!(select.from.is_none());
    let Expr::InSelect { select, .. } = expr("1 IN (WITH x AS (SELECT 1) SELECT 1)") else {
        panic!("not IN (SELECT ...)")
    };
    assert_eq!(select.with.unwrap().tables[0].name, "x");
}

#[test]
fn a_subquery_in_from_parses() {
    for (sql, alias) in [
        ("SELECT a FROM (SELECT a FROM t) s", Some("s")),
        ("SELECT a FROM (SELECT a FROM t) AS s", Some("s")),
        ("SELECT a FROM (SELECT a FROM t)", None),
    ] {
        let from = select(sql).from.unwrap();
        assert_eq!(from.first.name, "(subquery)", "{sql}");
        assert_eq!(from.first.alias.as_deref(), alias, "{sql}");
        assert!(from.first.subquery.is_some(), "{sql}");
    }
    let from = select("SELECT 1 FROM t JOIN (SELECT 1) u ON 1")
        .from
        .unwrap();
    assert!(from.first.subquery.is_none());
    assert!(from.joins[0].table.subquery.is_some());
    for sql in [
        "SELECT 1 FROM (WITH x AS (SELECT 1) SELECT 1)",
        "SELECT 1 FROM (VALUES (1))",
    ] {
        let from = select(sql).from.unwrap();
        assert!(from.first.subquery.is_some(), "{sql}");
    }
    assert_eq!(unsupported("SELECT 1 FROM (t)"), "a subquery in FROM");
}

#[test]
fn a_subquery_can_have_with_and_be_a_compound() {
    let column = |sql: &str| match select(sql).columns.remove(0) {
        ResultColumn::Expr { expr, .. } => expr,
        ResultColumn::Star => panic!("not an expression"),
    };
    let Expr::Exists(inner) = column("SELECT EXISTS (WITH x AS (SELECT 1) SELECT 1)") else {
        panic!("not EXISTS")
    };
    assert_eq!(inner.with.unwrap().tables[0].name, "x");
    assert!(matches!(
        column("SELECT (WITH x AS (SELECT 1) SELECT 1)"),
        Expr::Subquery(inner) if inner.with.is_some()
    ));
    // A compound is `SELECT *` from a common table that is the compound.
    let Expr::Subquery(inner) = column("SELECT (SELECT 1 UNION SELECT 2)") else {
        panic!("not a subquery")
    };
    assert_eq!(inner.columns, vec![ResultColumn::Star]);
    let with = inner.with.unwrap();
    assert_eq!(with.tables[0].name, SUBQUERY_NAME);
    assert!(matches!(with.tables[0].query, Query::Compound(_)));
    assert_eq!(inner.from.unwrap().first.name, SUBQUERY_NAME);
}

#[test]
fn returning_is_parsed() {
    let Statement::Insert(insert) = one("INSERT INTO t VALUES (1) RETURNING a, b + 1 AS c, *")
    else {
        panic!()
    };
    let items = insert.returning.unwrap();
    assert_eq!(items.len(), 3);
    assert!(matches!(&items[0], ResultColumn::Expr { alias: None, .. }));
    assert!(matches!(&items[1], ResultColumn::Expr { alias: Some(a), .. } if a == "c"));
    assert_eq!(items[2], ResultColumn::Star);
    for sql in [
        "INSERT INTO t DEFAULT VALUES RETURNING a",
        "INSERT INTO t SELECT 1 RETURNING a",
    ] {
        let Statement::Insert(insert) = one(sql) else {
            panic!()
        };
        assert_eq!(insert.returning.unwrap().len(), 1, "{sql}");
    }
    let Statement::Update(update) = one("UPDATE t SET a = 1 RETURNING a") else {
        panic!()
    };
    assert_eq!(update.returning.unwrap().len(), 1);
    let Statement::Delete(delete) = one("DELETE FROM t RETURNING a") else {
        panic!()
    };
    assert_eq!(delete.returning.unwrap().len(), 1);
    let Statement::Insert(plain) = one("INSERT INTO t VALUES (1)") else {
        panic!()
    };
    assert_eq!(plain.returning, None);
}

#[test]
fn returning_parse_errors() {
    assert!(parse("INSERT INTO t VALUES (1) RETURNING").is_err());
    assert!(parse("INSERT INTO t VALUES (1) RETURNING a,").is_err());
    let error = parse("INSERT INTO t VALUES (1) RETURNING t.*").unwrap_err();
    assert_eq!(
        error.to_string(),
        "RETURNING may not use \"TABLE.*\" wildcards"
    );
    assert!(parse("DELETE FROM t RETURNING \"t\".*").is_err());
    let window = parse("INSERT INTO t VALUES (1) RETURNING row_number() OVER ()").unwrap_err();
    assert_eq!(window.to_string(), "misuse of window function row_number()");
    let nested = parse("INSERT INTO t VALUES (1) RETURNING sum(abs(a)) OVER ()").unwrap_err();
    assert_eq!(nested.to_string(), "misuse of window function sum()");
}

fn upserts_of(sql: &str) -> Vec<Upsert> {
    match one(sql) {
        Statement::Insert(insert) => insert.upserts,
        other => panic!("not an INSERT: {other:?}"),
    }
}

#[test]
fn upsert_do_nothing_with_a_target() {
    let got = upserts_of("INSERT INTO t VALUES (1) ON CONFLICT (a, b) WHERE a > 0 DO NOTHING");
    let want = Upsert {
        target: Some(vec!["a".into(), "b".into()]),
        target_where: Some(cmp(CompareOp::Gt, col("a"), int(0))),
        action: UpsertAction::Nothing,
    };
    assert_eq!(got, [want]);
}

#[test]
fn upsert_without_a_target_and_returning() {
    let Statement::Insert(insert) =
        one("INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING RETURNING *")
    else {
        panic!()
    };
    let want = Upsert {
        target: None,
        target_where: None,
        action: UpsertAction::Nothing,
    };
    assert_eq!(insert.upserts, [want]);
    assert_eq!(insert.returning, Some(vec![ResultColumn::Star]));
}

#[test]
fn upsert_do_update_is_parsed() {
    let got = upserts_of(
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET b = 2, c = 3 WHERE b IS NULL",
    );
    assert_eq!(got.len(), 1);
    let UpsertAction::Update {
        assignments,
        where_clause,
    } = &got[0].action
    else {
        panic!("not DO UPDATE")
    };
    assert_eq!(
        assignments,
        &[("b".to_string(), int(2)), ("c".to_string(), int(3))]
    );
    assert!(where_clause.is_some());
    assert_eq!(got[0].target, Some(vec!["a".to_string()]));
}

#[test]
fn upsert_two_clauses() {
    let got =
        upserts_of("INSERT INTO t SELECT 1 ON CONFLICT (a) DO NOTHING ON CONFLICT DO NOTHING");
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].target, Some(vec!["a".to_string()]));
    assert_eq!(got[1].target, None);
}

#[test]
fn upsert_target_terms() {
    let got = upserts_of("INSERT INTO t VALUES (1) ON CONFLICT (t.a DESC, \"B\" ASC) DO NOTHING");
    assert_eq!(got[0].target, Some(vec!["a".to_string(), "B".to_string()]));
    let got = upserts_of("INSERT INTO main.T VALUES (1) ON CONFLICT (t.a) DO NOTHING");
    assert_eq!(got[0].target, Some(vec!["a".to_string()]));
    let got = upserts_of("INSERT INTO t VALUES (1) ON CONFLICT (MAIN.t.a DESC) DO NOTHING");
    assert_eq!(got[0].target, Some(vec!["a".to_string()]));
    let got = upserts_of("INSERT INTO temp.t VALUES (1) ON CONFLICT (Temp.T.b) DO NOTHING");
    assert_eq!(got[0].target, Some(vec!["b".to_string()]));
}

#[test]
fn upsert_parse_errors() {
    let syntax = [
        (
            "INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING ON CONFLICT (a) DO NOTHING",
            "near \"ON\": syntax error",
        ),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT () DO NOTHING",
            "near \")\": syntax error",
        ),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (a) DO SOMETHING",
            "near \"SOMETHING\": syntax error",
        ),
        (
            "INSERT INTO t SELECT * FROM s ON CONFLICT DO NOTHING",
            "near \"DO\": syntax error",
        ),
        (
            "INSERT INTO t SELECT 1 UNION SELECT * FROM s ON CONFLICT (a) DO NOTHING",
            "near \"DO\": syntax error",
        ),
        (
            "INSERT INTO t SELECT * FROM s JOIN r ON CONFLICT DO NOTHING",
            "near \"DO\": syntax error",
        ),
    ];
    for (sql, message) in syntax {
        let got = error(sql);
        assert!(matches!(got, Error::Syntax(_)), "{sql}: {got:?}");
        assert_eq!(got.to_string(), message, "{sql}");
    }
    let got = error("INSERT INTO t DEFAULT VALUES ON CONFLICT DO NOTHING");
    assert!(matches!(got, Error::Syntax(_)), "{got:?}");
    assert_eq!(
        error("INSERT INTO t VALUES (1) ON CONFLICT (x.a) DO NOTHING").to_string(),
        "no such column: x.a"
    );
    assert_eq!(
        error("INSERT INTO t VALUES (1) ON CONFLICT (main.x.a) DO NOTHING").to_string(),
        "no such column: main.x.a"
    );
    assert_eq!(
        error("INSERT INTO t VALUES (1) ON CONFLICT (temp.t.a) DO NOTHING").to_string(),
        "no such column: temp.t.a"
    );
    let got = error("INSERT INTO t VALUES (1) ON CONFLICT (a + 1) DO NOTHING");
    assert!(matches!(got, Error::Unsupported(_)), "{got:?}");
}

#[test]
fn upsert_after_a_select_that_does_not_end_with_from() {
    let accepted = [
        "INSERT INTO t SELECT * FROM s WHERE true ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT x FROM s GROUP BY x ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT x FROM s GROUP BY x HAVING x > 0 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM s ORDER BY 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM s LIMIT 5 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT 1 UNION ALL SELECT 2 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM s UNION SELECT 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT 1 UNION SELECT * FROM s ORDER BY 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT 1 UNION SELECT * FROM s LIMIT 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM s",
        "INSERT INTO t SELECT * FROM s JOIN r ON s.x = r.x ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT 1 UNION SELECT * FROM s LEFT JOIN r ON 1 ON CONFLICT DO NOTHING",
    ];
    for sql in accepted {
        assert!(parse(sql).is_ok(), "{sql}: {:?}", parse(sql));
    }
}
