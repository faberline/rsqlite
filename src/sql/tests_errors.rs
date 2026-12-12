//! Tests of the parser: the errors.

use super::*;
use crate::error::Error;

fn syntax(sql: &str) -> String {
    let error = parse(sql).unwrap_err();
    assert!(matches!(error, Error::Syntax(_)), "{sql}: {error:?}");
    error.to_string()
}

fn unsupported(sql: &str) -> String {
    let error = parse(sql).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{sql}: {error:?}");
    error.to_string().replacen("unsupported: ", "", 1)
}

#[test]
fn syntax_errors() {
    assert_eq!(syntax("SELEC 1"), "near \"SELEC\": syntax error");
    assert_eq!(syntax("SELECT"), "incomplete input");
    assert_eq!(syntax("SELECT 1 1"), "near \"1\": syntax error");
    assert_eq!(syntax("SELECT 1 FROM"), "incomplete input");
    assert_eq!(
        syntax("SELECT 1 FROM select"),
        "near \"select\": syntax error"
    );
    assert_eq!(
        syntax("SELECT a FROM t ORDER a"),
        "near \"a\": syntax error"
    );
    assert_eq!(syntax("SELECT (1"), "incomplete input");
    assert_eq!(syntax("SELECT )"), "near \")\": syntax error");
    assert_eq!(syntax("SELECT a. FROM t"), "near \"FROM\": syntax error");
    assert_eq!(syntax("SELECT 'a"), "unrecognized token: \"'a\"");
    assert_eq!(syntax("INSERT t VALUES (1)"), "near \"t\": syntax error");
    assert_eq!(
        syntax("INSERT INTO t (a VALUES (1)"),
        "near \"VALUES\": syntax error"
    );
    assert_eq!(
        syntax("INSERT INTO t (1) VALUES (1)"),
        "near \"1\": syntax error"
    );
    assert_eq!(
        syntax("INSERT INTO t (a, 1) VALUES (1)"),
        "near \"1\": syntax error"
    );
    assert_eq!(syntax("INSERT INTO t DEFAULT"), "incomplete input");
    assert_eq!(syntax("INSERT INTO t VALUES 1"), "near \"1\": syntax error");
    assert_eq!(
        syntax("INSERT INTO t VALUES ()"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("INSERT INTO t VALUES (1, )"),
        "near \")\": syntax error"
    );
    assert_eq!(syntax("INSERT INTO t VALUES (1"), "incomplete input");
    assert_eq!(syntax("INSERT INTO t"), "incomplete input");
    assert_eq!(syntax("DELETE t"), "near \"t\": syntax error");
    assert_eq!(syntax("DELETE FROM"), "incomplete input");
    assert_eq!(syntax("DELETE FROM t WHERE"), "incomplete input");
    assert_eq!(syntax("UPDATE SET a = 1"), "near \"SET\": syntax error");
    assert_eq!(syntax("UPDATE t a = 1"), "near \"a\": syntax error");
    assert_eq!(syntax("UPDATE t SET 1 = 1"), "near \"1\": syntax error");
    assert_eq!(syntax("UPDATE t SET a 1"), "near \"1\": syntax error");
    assert_eq!(syntax("UPDATE t SET a = "), "incomplete input");
    assert_eq!(
        syntax("UPDATE t SET a = 1 WHERE ,"),
        "near \",\": syntax error"
    );
    assert_eq!(syntax("BEGIN now"), "near \"now\": syntax error");
    assert_eq!(syntax("SELECT 1 WHERE a OR"), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a AND"), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE NOT"), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a ="), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a !="), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a IS"), "incomplete input");
    assert_eq!(syntax("SELECT 1 WHERE a <"), "incomplete input");
    assert_eq!(syntax("SELECT 1, "), "incomplete input");
    assert_eq!(syntax("SELECT 1 AS"), "incomplete input");
    assert_eq!(syntax("SELECT a FROM t ORDER BY"), "incomplete input");
    assert_eq!(syntax("SELECT a FROM t ORDER BY a,"), "incomplete input");
    assert_eq!(syntax("SELECT a FROM t LIMIT"), "incomplete input");
    assert_eq!(syntax("SELECT a FROM t LIMIT 1 OFFSET"), "incomplete input");
    assert_eq!(syntax("SELECT a FROM t LIMIT 1,"), "incomplete input");
    assert_eq!(syntax("SELECT * FROM a LEFT JOIN b"), "incomplete input");
    assert_eq!(syntax("SELECT * FROM a LEFT JOIN b ON"), "incomplete input");
}

#[test]
fn features_that_are_not_supported() {
    let cases = [
        ("SELECT * FROM a NATURAL JOIN b", "NATURAL joins"),
        ("SELECT * FROM a JOIN b USING (a)", "JOIN ... USING"),
        ("SELECT a FROM t WINDOW w AS ()", "a window definition"),
        ("SELECT a FROM t WHERE a REGEXP 'x'", "the operator REGEXP"),
        (
            "SELECT a FROM t ORDER BY a COLLATE NOCASE",
            "the operator COLLATE",
        ),
        (
            "SELECT a FROM t WHERE a IS DISTINCT FROM 1",
            "IS DISTINCT FROM",
        ),
        ("SELECT a FROM t WHERE (a, b) = (1, 2)", "a row value"),
        ("CREATE TABLE t(a DEFAULT ?)", "a bound parameter"),
        ("SELECT current_time", "the expression CURRENT_TIME"),
        ("SELECT t.* FROM t", "all columns of one table: `table.*`"),
        (
            "SELECT a FROM t ORDER BY a NULLS LAST",
            "NULLS FIRST and NULLS LAST",
        ),
        ("ROLLBACK TO x", "ROLLBACK TO a savepoint"),
        ("analyze t", "the statement ANALYZE"),
        ("SELECT a FROM t WHERE a MATCH 'x'", "the operator MATCH"),
        (
            "SELECT a FROM t WHERE a NOT MATCH 'x'",
            "the operator MATCH",
        ),
        ("SELECT current_date", "the expression CURRENT_DATE"),
        (
            "SELECT current_timestamp",
            "the expression CURRENT_TIMESTAMP",
        ),
        ("SELECT max(DISTINCT a, b) FROM t", "the function max()"),
        (
            "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
            "WITH before INSERT, UPDATE or DELETE",
        ),
        (
            "WITH x AS (SELECT 1) UPDATE t SET a = 1",
            "WITH before INSERT, UPDATE or DELETE",
        ),
        (
            "with x AS (SELECT 1) delete FROM t",
            "WITH before INSERT, UPDATE or DELETE",
        ),
    ];
    for (sql, feature) in cases {
        assert_eq!(unsupported(sql), feature, "{sql}");
    }
}

#[test]
fn syntax_errors_of_create_table() {
    assert_eq!(syntax("CREATE"), "incomplete input");
    assert_eq!(syntax("CREATE thing t(a)"), "near \"thing\": syntax error");
    assert_eq!(
        syntax("CREATE TABLE IF EXISTS t(a)"),
        "near \"EXISTS\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE IF NOT t(a)"),
        "near \"t\": syntax error"
    );
    assert_eq!(syntax("CREATE TABLE (a)"), "near \"(\": syntax error");
    assert_eq!(syntax("CREATE TABLE t"), "incomplete input");
    assert_eq!(syntax("CREATE TABLE t()"), "near \")\": syntax error");
    assert_eq!(syntax("CREATE TABLE t(a,)"), "near \")\": syntax error");
    assert_eq!(syntax("CREATE TABLE t(a"), "incomplete input");
    assert_eq!(
        syntax("CREATE TABLE t(a) WITHOUT x"),
        "near \"x\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a) nonsense"),
        "near \"nonsense\": syntax error"
    );
    assert_eq!(syntax("CREATE TABLE t(a VARCHAR(10)"), "incomplete input");
    assert_eq!(syntax("CREATE TABLE t(a VARCHAR(10"), "incomplete input");
    assert_eq!(
        syntax("CREATE TABLE t(a CONSTRAINT)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a PRIMARY)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a PRIMARY KEY ON x)"),
        "near \"x\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a PRIMARY KEY ON CONFLICT)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a PRIMARY KEY ON CONFLICT BOGUS)"),
        "near \"BOGUS\": syntax error"
    );
    // A column CHECK takes no ON CONFLICT clause.
    assert_eq!(
        syntax("CREATE TABLE t(a CHECK (a > 0) ON CONFLICT IGNORE)"),
        "near \"ON\": syntax error"
    );
    assert_eq!(syntax("CREATE TABLE t(a NOT)"), "near \")\": syntax error");
    assert_eq!(
        syntax("CREATE TABLE t(a NOT NULL ON)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a NULL ON)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a UNIQUE ON)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a CHECK)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a DEFAULT)"),
        "near \")\": syntax error"
    );
    assert_eq!(syntax("CREATE TABLE t(a DEFAULT (1)"), "incomplete input");
    assert_eq!(syntax("CREATE TABLE t(a DEFAULT (1"), "incomplete input");
    assert_eq!(
        syntax("CREATE TABLE t(a DEFAULT x.y)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a COLLATE)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a REFERENCES)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a REFERENCES p(x)"),
        "incomplete input"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a REFERENCES p(x"),
        "incomplete input"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a GENERATED)"),
        "near \")\": syntax error"
    );
    assert_eq!(syntax("CREATE TABLE t(a AS)"), "near \")\": syntax error");
    assert_eq!(
        syntax("CREATE TABLE t(a, CONSTRAINT)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, CONSTRAINT c a)"),
        "near \"a\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, PRIMARY (a))"),
        "near \"(\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, PRIMARY KEY a)"),
        "near \"a\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, PRIMARY KEY (a) ON)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, UNIQUE a)"),
        "near \"a\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, UNIQUE (a) ON)"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, CHECK a)"),
        "near \"a\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, FOREIGN (a))"),
        "near \"(\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, FOREIGN KEY a)"),
        "near \"a\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, FOREIGN KEY (a))"),
        "near \")\": syntax error"
    );
    assert_eq!(
        syntax("CREATE TABLE t(a, FOREIGN KEY (a) REFERENCES)"),
        "near \")\": syntax error"
    );
}

#[test]
fn statements_that_are_not_supported() {
    assert_eq!(
        unsupported("create temp view v AS SELECT 1"),
        "the statement CREATE TEMP"
    );
    assert_eq!(
        unsupported("CREATE TEMP INDEX i ON t(a)"),
        "the statement CREATE TEMP"
    );
    assert_eq!(
        unsupported("CREATE TEMPORARY VIEW v AS SELECT 1"),
        "the statement CREATE TEMPORARY"
    );
    assert_eq!(
        unsupported("CREATE TABLE t AS SELECT 1"),
        "CREATE TABLE with AS SELECT"
    );
}

#[test]
fn aggregate_calls_with_the_wrong_arguments() {
    let wrong = |name: &str| Error::Sql(format!("wrong number of arguments to function {name}()"));
    assert_eq!(parse("SELECT sum(*) FROM t").unwrap_err(), wrong("sum"));
    assert_eq!(parse("SELECT sum() FROM t").unwrap_err(), wrong("sum"));
    assert_eq!(
        parse("SELECT Total(a, b) FROM t").unwrap_err(),
        wrong("total")
    );
    assert_eq!(parse("SELECT avg(a, b) FROM t").unwrap_err(), wrong("avg"));
    assert_eq!(
        parse("SELECT group_concat() FROM t").unwrap_err(),
        wrong("group_concat")
    );
    assert_eq!(
        parse("SELECT group_concat(*) FROM t").unwrap_err(),
        wrong("group_concat")
    );
    assert_eq!(
        parse("SELECT group_concat(a, b, a) FROM t").unwrap_err(),
        wrong("group_concat")
    );
    assert_eq!(
        parse("SELECT sum(DISTINCT a, b) FROM t").unwrap_err(),
        wrong("sum")
    );
    let distinct_error = Error::Sql("DISTINCT aggregates must have exactly one argument".into());
    assert_eq!(
        parse("SELECT group_concat(DISTINCT a, ',') FROM t").unwrap_err(),
        distinct_error
    );
    assert_eq!(
        parse("SELECT count(DISTINCT) FROM t").unwrap_err(),
        distinct_error
    );
    assert!(matches!(
        parse("SELECT count(DISTINCT *) FROM t").unwrap_err(),
        Error::Syntax(_)
    ));
    assert_eq!(
        parse("SELECT min(DISTINCT a, b) FROM t").unwrap_err(),
        Error::Unsupported("the function min()".into())
    );
}

#[test]
fn a_text_limit_is_a_datatype_mismatch() {
    assert_eq!(
        parse("SELECT a FROM t LIMIT 'x'").unwrap_err(),
        Error::Sql("datatype mismatch".into())
    );
    assert_eq!(
        unsupported("SELECT a FROM t LIMIT 1 + 1"),
        "a LIMIT or OFFSET that is not an integer constant"
    );
}

#[test]
fn vacuum_into_and_a_schema_name_are_unsupported() {
    assert_eq!(
        parse("VACUUM INTO 'x.db'").unwrap_err(),
        Error::Unsupported("VACUUM INTO".into())
    );
    assert_eq!(
        parse("VACUUM main").unwrap_err(),
        Error::Unsupported("VACUUM with a schema name".into())
    );
}

/// `text` `count` times.
fn times(text: &str, count: usize) -> String {
    text.repeat(count)
}

/// Parse on a thread with a large stack: a debug build of the parser uses
/// much stack for each level.
fn on_a_large_stack(sql: String) -> crate::error::Result<usize> {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || parse(&sql).map(|statements| statements.len()))
        .unwrap()
        .join()
        .unwrap()
}

/// A statement with `count` levels.
type Shape = fn(usize) -> String;

const RECURSION: &str = "Recursion limit";
const TOO_LARGE: &str = "Expression tree is too large (maximum depth 500)";

/// The first count of `shape` that the parser refuses, and its message.
/// The counts below it parse.
fn first_refused(shape: Shape, from: usize) -> (usize, String) {
    let refused = |count| Some((count, on_a_large_stack(shape(count)).err()?));
    let (count, error): (usize, Error) = (from..).find_map(refused).unwrap();
    assert!(matches!(error, Error::Syntax(_)), "{count}: {error:?}");
    (count, error.to_string())
}

#[test]
fn nesting_has_a_limit() {
    let shapes: [(Shape, usize); 7] = [
        (
            |n| format!("SELECT {}1{}", times("(", n), times(")", n)),
            100,
        ),
        (
            |n| format!("SELECT {}1{}", times("abs(", n), times(")", n)),
            100,
        ),
        (
            |n| format!("SELECT {}1{}", times("1+(", n), times(")", n)),
            100,
        ),
        (
            |n| format!("SELECT {}1{}", times("1 IN (", n), times(")", n)),
            100,
        ),
        (
            |n| format!("SELECT {}1{}", times("CAST(", n), times(" AS INT)", n)),
            100,
        ),
        (
            |n| {
                format!(
                    "SELECT {}1{}",
                    times("CASE WHEN 1 THEN ", n),
                    times(" END", n)
                )
            },
            100,
        ),
        (
            |n| format!("SELECT {}1{}", times("(SELECT ", n), times(")", n)),
            50,
        ),
    ];
    for (shape, limit) in shapes {
        let refused = first_refused(shape, limit - 2);
        assert_eq!(refused, (limit, RECURSION.to_string()), "{}", shape(1));
    }
    // A query in FROM is a level, and so is the statement.
    let from = |n| {
        format!(
            "SELECT * FROM {}(SELECT 1){}",
            times("(SELECT * FROM ", n),
            times(")", n)
        )
    };
    assert_eq!(first_refused(from, 96), (99, RECURSION.to_string()));
    let with = |n| {
        format!(
            "{}SELECT 1{}",
            times("WITH c AS (", n),
            times(") SELECT 1", n)
        )
    };
    assert_eq!(first_refused(with, 96), (100, RECURSION.to_string()));
    // The limit is for the depth, not for the count.
    let wide = format!("SELECT {}1", times("(1)+abs(1)+", 200));
    assert_eq!(on_a_large_stack(wide).unwrap(), 1);
    let after = format!("SELECT {}1{}; SELECT (1)", times("(", 99), times(")", 99));
    assert_eq!(on_a_large_stack(after).unwrap(), 2);
}

#[test]
fn the_height_of_an_expression_has_a_limit() {
    let shapes: [Shape; 13] = [
        |n| format!("SELECT {}1", times("NOT ", n)),
        |n| format!("SELECT {}1", times("- ", n)),
        |n| format!("SELECT {}1", times("+", n)),
        |n| format!("SELECT {}1", times("~", n)),
        |n| format!("SELECT 1{}", times(" OR 1", n)),
        |n| format!("SELECT 1{}", times(" AND 1", n)),
        |n| format!("SELECT 1{}", times(" = 1", n)),
        |n| format!("SELECT 1{}", times(" < 1", n)),
        |n| format!("SELECT 1{}", times(" & 1", n)),
        |n| format!("SELECT 1{}", times(" + 1", n)),
        |n| format!("SELECT 1{}", times(" * 1", n)),
        |n| format!("SELECT 1{}", times(" || 1", n)),
        |n| format!("SELECT 1{}", times(" ISNULL", n)),
    ];
    for shape in shapes {
        let (count, message) = first_refused(shape, 490);
        assert_eq!((count, message.as_str()), (500, TOO_LARGE), "{}", shape(1));
    }
    // A long row of signs or of `NOT` gives the error and does not use the
    // stack.
    for sign in ["NOT ", "- ", "~", "+"] {
        let error = parse(&format!("SELECT {}1", times(sign, 200_000))).unwrap_err();
        assert_eq!(error.to_string(), TOO_LARGE, "{sign}");
    }
    assert_eq!(
        parse("SELECT -~+a, ~-9223372036854775808").unwrap().len(),
        1
    );
    let error = parse(&format!("SELECT 1{}", times("+1", 200_000))).unwrap_err();
    assert_eq!(error.to_string(), TOO_LARGE);
    let error = parse(&format!("SELECT {}1", times("(", 200_000))).unwrap_err();
    assert_eq!(error.to_string(), RECURSION);
}

#[test]
fn the_height_counts_the_tallest_child() {
    // The height of each operand is 498: the node over them is 499.
    let tall = format!("1{}", times("+1", 497));
    let pairs = [
        format!("SELECT ({tall}) * 2"),
        format!("SELECT 2 * ({tall})"),
        format!("SELECT abs({tall})"),
    ];
    for sql in pairs {
        assert_eq!(on_a_large_stack(sql.clone()).unwrap(), 1, "{}", &sql[..20]);
    }
    // One more level in a child at any place is too much.
    let taller = format!("1{}", times("+1", 499));
    let places = [
        format!("SELECT 1 BETWEEN ({taller}) AND 2"),
        format!("SELECT 1 BETWEEN 2 AND ({taller})"),
        format!("SELECT 'a' LIKE ({taller}) ESCAPE 'b'"),
        format!("SELECT 'a' LIKE 'b' ESCAPE ({taller})"),
        format!("SELECT 1 IN (1, ({taller}), 2)"),
        format!("SELECT CASE WHEN ({taller}) THEN 1 ELSE 2 END"),
        format!("SELECT coalesce(1, ({taller}), 2)"),
        format!("SELECT (SELECT 1 FROM t WHERE {taller})"),
        format!("SELECT 1 IN (SELECT a FROM t ORDER BY {taller})"),
        format!("SELECT -9223372036854775808{}", times("+1", 500)),
    ];
    for sql in places {
        let error = on_a_large_stack(sql.clone()).unwrap_err();
        assert_eq!(error.to_string(), TOO_LARGE, "{}", &sql[..30]);
    }
    // Brackets make a level of nesting and a level of height.
    let brackets = |n| {
        format!(
            "SELECT {}{}1{}",
            times("NOT ", 420),
            times("(", n),
            times(")", n)
        )
    };
    assert_eq!(first_refused(brackets, 70), (80, TOO_LARGE.to_string()));
}

#[test]
fn a_chain_of_between_does_not_copy_its_value() {
    let chain = format!("SELECT a{} FROM t", " NOT BETWEEN b AND c".repeat(400));
    assert!(on_a_large_stack(chain).is_ok());
}
