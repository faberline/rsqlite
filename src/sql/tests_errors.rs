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
        (
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x",
            "RIGHT, FULL and NATURAL joins",
        ),
        (
            "SELECT * FROM a FULL JOIN b",
            "RIGHT, FULL and NATURAL joins",
        ),
        (
            "SELECT * FROM a NATURAL JOIN b",
            "RIGHT, FULL and NATURAL joins",
        ),
        ("SELECT * FROM a JOIN b USING (a)", "JOIN ... USING"),
        ("SELECT * FROM (SELECT 1)", "a subquery in FROM"),
        ("SELECT * FROM temp.t", "a schema name before a table name"),
        ("SELECT a FROM t GROUP BY a", "GROUP BY and HAVING"),
        ("SELECT a FROM t HAVING a", "GROUP BY and HAVING"),
        ("SELECT a FROM t WINDOW w AS ()", "a window definition"),
        ("SELECT 1 UNION SELECT 2", "a compound SELECT"),
        ("SELECT hex(a) FROM t", "the function hex()"),
        ("SELECT min(a, b) FROM t", "the function min()"),
        ("SELECT max(a, b) FROM t", "the function max()"),
        ("SELECT a FROM t WHERE a IN (SELECT 1)", "a subquery"),
        ("SELECT (SELECT 1)", "a subquery"),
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
        (
            "INSERT OR REPLACE INTO t VALUES (1)",
            "INSERT OR with a conflict action",
        ),
        ("INSERT INTO t SELECT 1", "INSERT with a SELECT"),
        (
            "UPDATE OR IGNORE t SET a = 1",
            "UPDATE OR with a conflict action",
        ),
        ("ROLLBACK TO x", "ROLLBACK TO a savepoint"),
        ("DROP VIEW t", "the statement DROP"),
        ("pragma page_size", "the statement PRAGMA"),
        ("WITH x AS (SELECT 1) SELECT * FROM x", "the statement WITH"),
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
        unsupported("create view v AS SELECT 1"),
        "the statement CREATE VIEW"
    );
    assert_eq!(
        unsupported("CREATE TEMP TABLE t(a)"),
        "the statement CREATE TEMP"
    );
    assert_eq!(
        unsupported("CREATE TABLE t AS SELECT 1"),
        "CREATE TABLE with AS SELECT"
    );
    assert_eq!(
        unsupported("CREATE TABLE temp.t(a)"),
        "a schema name before a table name"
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
    match parse("SELECT a FROM t LIMIT 'x'").unwrap_err() {
        Error::Sql(message) => assert_eq!(message, "datatype mismatch"),
        other => panic!("not an SQL error: {other:?}"),
    }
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
