//! Scalar functions, compared with the reference program.

use crate::differential::{same, same_all, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;

/// The operands of the tests: each class of value, with its edge cases.
fn operands() -> Vec<&'static str> {
    vec![
        "0",
        "1",
        "-1",
        "7",
        "-7",
        "3",
        "2.5",
        "-2.5",
        "0.0",
        "1e308",
        "-1e308",
        "9223372036854775807",
        "-9223372036854775808",
        "9223372036854775808",
        "NULL",
        "'12'",
        "' 12 '",
        "'1.5'",
        "'1e3'",
        "'abc'",
        "'12abc'",
        "''",
        "'日本é'",
        "x'31'",
        "x'6162'",
    ]
}

#[test]
fn typeof_length_and_abs_match_the_reference() {
    let dir = TempDir::new("function-unary");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["typeof", "length", "abs"] {
        for x in operands() {
            queries.push(format!("SELECT {name}({x})"));
        }
    }
    assert_eq!(same_all(&db, &queries), 3 * 25);
}

#[test]
fn coalesce_ifnull_and_nullif_match_the_reference() {
    let dir = TempDir::new("function-pairs");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for left in operands() {
        for right in operands() {
            queries.push(format!("SELECT ifnull({left}, {right})"));
            queries.push(format!("SELECT coalesce({left}, {right})"));
            queries.push(format!("SELECT nullif({left}, {right})"));
        }
    }
    for x in operands() {
        queries.push(format!("SELECT coalesce(NULL, NULL, {x})"));
    }
    assert_eq!(same_all(&db, &queries), 3 * 25 * 25 + 25);
}

#[test]
fn iif_matches_the_reference() {
    let dir = TempDir::new("function-iif");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for cond in operands() {
        queries.push(format!("SELECT iif({cond}, 'yes', 'no')"));
        queries.push(format!("SELECT iif({cond}, NULL, 2)"));
    }
    assert_eq!(same_all(&db, &queries), 2 * 25);
}

#[test]
fn functions_over_columns_match_the_reference() {
    let twins = Twins::new(
        "function-columns",
        "CREATE TABLE t(i INTEGER, r REAL, tx TEXT, b BLOB, n NUMERIC); \
         INSERT INTO t VALUES (1, 2.5, 'x', x'31', '7'), \
         (NULL, NULL, NULL, NULL, NULL), \
         (-9223372036854775807, -0.5, '12abc', x'', '1e3');",
    );
    same(
        &twins.ours,
        &[
            "SELECT typeof(i), typeof(r), typeof(tx), typeof(b), typeof(n) FROM t ORDER BY rowid",
            "SELECT abs(i), abs(r), abs(tx), abs(b), abs(n) FROM t ORDER BY rowid",
            "SELECT length(tx), length(b), length(i), length(r) FROM t ORDER BY rowid",
            "SELECT coalesce(i, r, 0), ifnull(tx, 'none') FROM t ORDER BY rowid",
            "SELECT abs(sum(i)) FROM t",
            "SELECT coalesce(max(i), 0) FROM t",
        ],
    );
}

#[test]
fn bad_calls_match_the_reference_errors() {
    let dir = TempDir::new("function-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    for sql in [
        "SELECT abs()",
        "SELECT ABS()",
        "SELECT Foo(1)",
        "SELECT abs(1, 2)",
        "SELECT ifnull(1)",
        "SELECT nullif(1)",
        "SELECT coalesce(1)",
        "SELECT abs(-9223372036854775808)",
        "SELECT typeof()",
        "SELECT length(1, 2)",
        "SELECT iif(1)",
    ] {
        same_error(&db, sql);
    }
}
