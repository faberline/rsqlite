//! `IS [NOT] TRUE` and `IS [NOT] FALSE`, the smallest integer behind signs,
//! the hex number that is too big, and `AND` or `OR` with a number, compared
//! with the reference program.

use crate::differential::{rsqlite_rows, same, same_all, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;
use rsqlite::{Database, Value};
use std::path::PathBuf;

/// The table of the issue, and one table for each column affinity.
fn db(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(name);
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a INTEGER, b TEXT); \
         INSERT INTO t VALUES (1, '1'), (2, '10'), (3, NULL), (NULL, '3'); \
         CREATE TABLE ti(a INTEGER); CREATE TABLE tt(a TEXT); CREATE TABLE tr(a REAL); \
         CREATE TABLE tn(a NUMERIC); CREATE TABLE tb(a);",
    )
    .unwrap();
    for table in ["ti", "tt", "tr", "tn", "tb"] {
        let rows =
            "(NULL), (0), (1), (2), (-3), (0.5), (0.0), ('0'), ('x'), ('2x'), (''), (x'31'), (x'')";
        reference::exec(&db, &format!("INSERT INTO {table}(a) VALUES {rows}")).unwrap();
    }
    (dir, db)
}

/// The values of each class, with the edge cases of the truth.
const VALUES: [&str; 17] = [
    "NULL", "0", "1", "2", "-1", "0.5", "0.0", "-0.0", "1e300", "'x'", "'2x'", "''", "'0.5'",
    "' 1'", "x'31'", "x'30'", "x''",
];

#[test]
fn the_truth_of_each_value() {
    let (_dir, db) = db("truth_values");
    let mut queries = Vec::new();
    for value in VALUES {
        for word in ["TRUE", "FALSE", "true", "(TRUE)", "((FALSE))", "( false )"] {
            for is in ["IS", "IS NOT"] {
                queries.push(format!("SELECT {value} {is} {word}"));
                queries.push(format!("SELECT count(*) FROM t WHERE {value} {is} {word}"));
            }
        }
    }
    for table in ["ti", "tt", "tr", "tn", "tb"] {
        queries.push(format!(
            "SELECT a, a IS TRUE, a IS NOT TRUE, a IS FALSE, a IS NOT FALSE FROM {table}"
        ));
        for filter in ["a IS TRUE", "a IS NOT TRUE", "a IS FALSE", "a IS NOT FALSE"] {
            queries.push(format!("SELECT rowid FROM {table} WHERE {filter}"));
            queries.push(format!("SELECT rowid FROM {table} WHERE NOT ({filter})"));
        }
    }
    assert!(same_all(&db, &queries) > 400);
}

#[test]
fn the_rows_of_the_issue() {
    let (_dir, db) = db("truth_issue");
    same(
        &db,
        &[
            "SELECT 0.5 IS TRUE, 1e300 IS TRUE",
            "SELECT 0.5 IS NOT TRUE, 0.5 IS FALSE, 0.5 IS NOT FALSE",
            "SELECT 2 IS (TRUE), 2 IS ((TRUE)), 2 IS NOT (FALSE), 0 IS (FALSE)",
            "SELECT 'x' IS TRUE, '2x' IS TRUE, x'31' IS TRUE, '' IS FALSE",
            "SELECT NULL IS TRUE, NULL IS NOT TRUE, NULL IS FALSE, NULL IS NOT FALSE",
            "SELECT -+9223372036854775808, -((9223372036854775808))",
            "SELECT typeof(-+9223372036854775808), typeof(-((9223372036854775808)))",
        ],
    );
    same(
        &db,
        &[
            "SELECT abs(-9223372036854775807 - a) AND 0 FROM t",
            "SELECT abs(-9223372036854775807 - a) OR 1 FROM t",
        ],
    );
}

#[test]
fn the_word_has_to_be_alone() {
    let (_dir, db) = db("truth_alone");
    let mut queries = Vec::new();
    for value in ["0", "1", "2", "NULL", "0.5", "'x'", "a"] {
        for right in [
            "+TRUE",
            "(+TRUE)",
            "-TRUE",
            "(TRUE AND 1)",
            "(TRUE OR 0)",
            "TRUE + 0",
            "TRUE = 1",
            "1",
            "0",
            "NULL",
            "(1)",
            "CAST(TRUE AS TEXT)",
            "abs(TRUE)",
            "(SELECT TRUE)",
            "CASE WHEN 1 THEN TRUE END",
        ] {
            for is in ["IS", "IS NOT"] {
                queries.push(format!("SELECT {value} {is} {right} FROM t"));
            }
        }
        for op in ["=", "<>", "<", ">=", "+", "AND", "OR", "||"] {
            queries.push(format!(
                "SELECT {value} {op} TRUE, TRUE {op} {value} FROM t"
            ));
        }
        queries.push(format!(
            "SELECT TRUE IS {value}, FALSE IS NOT {value} FROM t"
        ));
    }
    for sql in [
        "SELECT 1 IS TRUE IS TRUE, 2 IS TRUE = 1, 2 IS NOT TRUE IS FALSE",
        "SELECT 2 IS TRUE AND 1, 0 IS TRUE OR 1, NOT 2 IS TRUE, NOT 0 IS NOT FALSE",
        "SELECT 3 IS TRUE IS NOT FALSE IS TRUE IS NOT TRUE",
        "SELECT a IS TRUE, b IS TRUE, a IS FALSE, b IS FALSE FROM t",
        "SELECT a + 1 IS TRUE, a - 1 IS FALSE, -a IS TRUE, ~a IS FALSE FROM t",
        "SELECT count(*) IS TRUE, sum(a) IS NOT TRUE, max(b) IS FALSE FROM t",
        "SELECT a IS TRUE, count(*) FROM t GROUP BY a IS TRUE",
        "SELECT a IS TRUE, count(*) FROM t GROUP BY 1 HAVING count(*) IS TRUE",
        "SELECT a FROM t ORDER BY a IS TRUE, a",
        "SELECT CASE a IS FALSE WHEN 1 THEN 'y' ELSE 'n' END FROM t",
        "SELECT a FROM t WHERE (SELECT a IS TRUE) AND a IS NOT FALSE",
        "SELECT x.a, y.a FROM t x JOIN t y ON x.a IS TRUE AND y.a IS NOT TRUE",
        "SELECT a FROM t WHERE a IN (SELECT a IS TRUE FROM t)",
        "SELECT a IS TRUE IN (1, 0), a BETWEEN 0 AND 1 IS TRUE FROM t",
    ] {
        queries.push(sql.to_string());
    }
    same_all(&db, &queries);
}

#[test]
fn is_distinct_from_stays_unsupported() {
    let (_dir, db) = db("truth_distinct");
    for sql in [
        "SELECT 1 IS NOT DISTINCT FROM TRUE",
        "SELECT 1 IS DISTINCT FROM FALSE",
    ] {
        let got = rsqlite_rows(&db, sql).unwrap_err();
        assert_eq!(got, "unsupported: IS DISTINCT FROM", "{sql}");
    }
}

#[test]
fn the_smallest_integer_behind_signs_and_brackets() {
    let (_dir, db) = db("truth_smallest");
    let mut queries = Vec::new();
    for text in [
        "-9223372036854775808",
        "-(9223372036854775808)",
        "-(+9223372036854775808)",
        "-+9223372036854775808",
        "-(((9223372036854775808)))",
        "-+(+(9223372036854775808))",
        "+-9223372036854775808",
        "-(+ +9223372036854775808)",
        "-(-9223372036854775808)",
        "- -9223372036854775808",
        "-+-9223372036854775808",
        "+9223372036854775808",
        "~-9223372036854775808",
        "-~9223372036854775808",
        "-(9223372036854775808 + 0)",
        "-(9223372036854775808) + 0",
        "- (9223372036854775807 + 1)",
        "-(9223372036854775809)",
        "-9223372036854775807",
        "0 - 9223372036854775808",
        "1 - -9223372036854775808",
        "-0x7fffffffffffffff",
        "0x8000000000000000",
        "1 - 0x8000000000000000",
    ] {
        queries.push(format!(
            "SELECT {text}, typeof({text}), {text} = -9223372036854775808"
        ));
        queries.push(format!(
            "SELECT a FROM t WHERE {text} < a OR {text} IS NULL"
        ));
    }
    same_all(&db, &queries);
}

#[test]
fn the_smallest_hex_number_behind_a_minus_is_an_error() {
    let (_dir, db) = db("truth_hex");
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
        same_error(&db, &format!("SELECT {text}"));
        same_error(&db, &format!("SELECT a FROM t WHERE {text} < a"));
    }
}

/// `abs` of the smallest integer is an error: the row with a = 1 has it, and
/// the others have an overflow before it.
const FAILS: &str = "abs(-9223372036854775807 - a)";
const FAILS_X: &str = "abs(-9223372036854775807 - x.a)";

#[test]
fn and_with_zero_and_or_with_a_number_do_not_run_the_other_side() {
    let (_dir, db) = db("truth_fold");
    let mut queries = Vec::new();
    for zero in ["0", "(0)", "((0))", "FALSE", "0x0", "false"] {
        for sql in [
            format!("SELECT {FAILS} AND {zero} FROM t"),
            format!("SELECT {zero} AND {FAILS} FROM t"),
            format!("SELECT a FROM t WHERE {FAILS} AND {zero}"),
            format!("SELECT a FROM t WHERE NOT ({zero} AND {FAILS})"),
            format!("SELECT CASE WHEN {FAILS} AND {zero} THEN 'y' ELSE 'n' END FROM t"),
            format!("SELECT x.a FROM t x JOIN t y ON {FAILS_X} AND {zero}"),
            format!("SELECT {FAILS} AND 1 AND {zero} FROM t"),
            format!("SELECT {FAILS} AND ({zero} AND a) FROM t"),
            format!("SELECT {FAILS} AND ({zero} OR {zero}) FROM t"),
            format!("SELECT {FAILS} AND (1 AND {zero}) FROM t"),
            format!("SELECT a FROM t WHERE (a IS NULL OR {FAILS}) AND {zero}"),
        ] {
            queries.push(sql);
        }
    }
    for one in [
        "1",
        "(1)",
        "2",
        "TRUE",
        "true",
        "0x1",
        "2147483647",
        "0x7fffffff",
        "(2)",
    ] {
        for sql in [
            format!("SELECT {FAILS} OR {one} FROM t"),
            format!("SELECT {one} OR {FAILS} FROM t"),
            format!("SELECT a FROM t WHERE {FAILS} OR {one}"),
            format!("SELECT a FROM t WHERE NOT ({one} OR {FAILS})"),
            format!("SELECT count(*) FROM t GROUP BY a HAVING {FAILS} OR {one}"),
            format!("SELECT CASE WHEN {FAILS} OR {one} THEN 'y' ELSE 'n' END FROM t"),
            format!("SELECT x.a FROM t x JOIN t y ON {FAILS_X} OR {one}"),
            format!("SELECT (({FAILS} OR {one}) AND a) FROM t"),
            format!("SELECT {FAILS} OR (1 AND {one}) FROM t"),
            format!("SELECT {FAILS} OR (0 OR {one}) FROM t"),
        ] {
            queries.push(sql);
        }
    }
    same_all(&db, &queries);
}

#[test]
fn a_side_that_is_not_such_a_number_runs() {
    let (_dir, db) = db("truth_no_fold");
    for side in [
        "+0",
        "-0",
        "(+0)",
        "0.0",
        "0e0",
        "-0.0",
        "NULL",
        "(1 = 2)",
        "'0'",
        "''",
        "x'00'",
        "CAST(0 AS INTEGER)",
        "(SELECT 0)",
        "abs(0)",
        "0 + 0",
        "NOT 1",
        "a * 0",
        "(0 = 0) - 1",
    ] {
        same_error(&db, &format!("SELECT {FAILS} AND {side} FROM t"));
        same_error(&db, &format!("SELECT {side} AND {FAILS} FROM t"));
    }
    for side in [
        "+1",
        "-1",
        "(+1)",
        "+2",
        "2147483648",
        "9223372036854775807",
        "0x80000000",
        "0xffffffffffffffff",
        "0",
        "0.5",
        "1.0",
        "NULL",
        "'1'",
        "x'31'",
        "CAST(1 AS INT)",
        "(SELECT 1)",
        "abs(1)",
        "1 + 0",
        "NOT 0",
        "(1 = 1)",
        "-1.5",
        "+0",
        "-0",
    ] {
        same_error(&db, &format!("SELECT {FAILS} OR {side} FROM t"));
        same_error(&db, &format!("SELECT {side} OR {FAILS} FROM t"));
        same_error(&db, &format!("SELECT a FROM t WHERE {FAILS} OR {side}"));
    }
    for side in ["1", "(1)", "2", "TRUE", "+1"] {
        same_error(&db, &format!("SELECT {FAILS} AND {side} FROM t"));
    }
    for side in ["0", "(0)", "FALSE", "+0"] {
        same_error(&db, &format!("SELECT {FAILS} OR {side} FROM t"));
    }
}

#[test]
fn a_fold_gives_the_value_of_the_reference() {
    let (_dir, db) = db("truth_fold_values");
    let mut queries = Vec::new();
    for left in [
        "0",
        "1",
        "2",
        "NULL",
        "a",
        "b",
        "'x'",
        "0.5",
        "(a = 1)",
        "a IS NULL",
        "a + b",
    ] {
        for right in [
            "0", "1", "2", "NULL", "a", "b", "(0)", "(2)", "FALSE", "TRUE", "+0", "-1",
        ] {
            for op in ["AND", "OR"] {
                queries.push(format!("SELECT {left} {op} {right} FROM t"));
                queries.push(format!("SELECT rowid FROM t WHERE {left} {op} {right}"));
                queries.push(format!(
                    "SELECT rowid FROM t WHERE NOT ({left} {op} {right})"
                ));
                queries.push(format!("SELECT ({left} {op} {right}) IS NULL FROM t"));
            }
        }
    }
    same_all(&db, &queries);
}

#[test]
fn an_aggregate_next_to_a_fold_still_makes_the_aggregate_query() {
    let (_dir, db) = db("truth_fold_aggregate");
    same(
        &db,
        &[
            "SELECT count(*) AND 0 FROM t",
            "SELECT count(*) OR 1 FROM t",
            "SELECT a, count(*) AND 0 FROM t",
            "SELECT sum(a) AND 0, 5 FROM t",
            "SELECT 0 AND max(a), min(b) OR 1 FROM t",
            "SELECT a FROM t GROUP BY a HAVING count(*) OR 1",
            "SELECT a FROM t GROUP BY a HAVING 1 OR count(*) > 2",
            "SELECT a FROM t GROUP BY a ORDER BY count(*) AND 0",
            "SELECT a FROM t ORDER BY count(*) OR 1",
            "SELECT (count(*) AND 0) + 1 FROM t",
        ],
    );
    for sql in [
        "SELECT count(*) OR 1 FROM t GROUP BY 1",
        "SELECT count(*) AND 0 FROM t GROUP BY 1",
        "SELECT (count(*) OR 1) FROM t GROUP BY 1",
        "SELECT 1 OR count(*) FROM t GROUP BY 1",
        "SELECT 0 AND count(*) FROM t GROUP BY 1",
        "SELECT a FROM t GROUP BY count(*) OR 1",
        "SELECT a FROM t WHERE count(*) OR 1",
        "SELECT a FROM t WHERE 0 AND count(*)",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn a_name_that_does_not_exist_next_to_a_fold_is_still_an_error() {
    // The reference gives 0 for `nosuch AND 0`. rsqlite binds each side before
    // it folds, so it keeps the error: README, "Known differences".
    let (_dir, db) = db("truth_unknown_name");
    for sql in [
        "SELECT nosuch AND 0",
        "SELECT 0 AND nosuch",
        "SELECT nosuch OR 1",
        "SELECT a FROM t WHERE 1 OR nosuch",
    ] {
        assert_eq!(
            rsqlite_rows(&db, sql).unwrap_err(),
            "no such column: nosuch",
            "{sql}"
        );
    }
}

#[test]
fn a_parameter_is_not_a_number_of_the_text() {
    let (_dir, db) = db("truth_param");
    let mut database = Database::open(&db).unwrap();
    for (sql, value) in [
        (format!("SELECT {FAILS} AND ? FROM t"), 0),
        (format!("SELECT {FAILS} OR ?1 FROM t"), 1),
        (format!("SELECT {FAILS} AND (:x) FROM t"), 0),
    ] {
        let error = database.query_with(&sql, &[Value::Integer(value)]);
        assert_eq!(error.unwrap_err().to_string(), "integer overflow", "{sql}");
    }
}

#[test]
fn check_and_when_fold_too() {
    let setup = format!(
        "CREATE TABLE c(a CHECK ({FAILS} OR 1)); CREATE TABLE log(x); \
         CREATE TRIGGER r AFTER INSERT ON c WHEN {FAILS} AND 0 BEGIN \
         INSERT INTO log VALUES (new.a); END; \
         CREATE TRIGGER s AFTER INSERT ON c WHEN {FAILS} OR 1 BEGIN \
         INSERT INTO log VALUES (new.a * 10); END;"
    );
    let twins = Twins::new("truth_check", &setup);
    twins.step("INSERT INTO c VALUES (1), (2), (NULL)");
    twins.compare(&["c", "log"]);
}

#[test]
fn a_truth_word_and_a_plus_in_a_trigger_body_read_the_new_row() {
    let setup = "CREATE TABLE c(a); CREATE TABLE log(x, y, z); \
         CREATE TRIGGER r AFTER INSERT ON c BEGIN \
         INSERT INTO log VALUES (new.a IS TRUE, new.a IS NOT FALSE, +new.a); END;";
    let twins = Twins::new("truth_trigger", setup);
    twins.step("INSERT INTO c VALUES (2), (0.5), ('x'), ('1x'), (NULL), (0)");
    twins.compare(&["c", "log"]);
}
