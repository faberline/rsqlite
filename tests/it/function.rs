//! The scalar functions, compared with the reference program.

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
        "x'31'",
        "x'6162'",
        "'日本é'",
    ]
}

#[test]
fn one_argument_functions_match_the_reference() {
    let dir = TempDir::new("function-one");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["typeof", "length"] {
        for x in operands() {
            queries.push(format!("SELECT {name}({x})"));
        }
    }
    // The smallest integer has no positive form: `abs` of it is an error,
    // which `errors_match_the_reference` checks.
    for x in operands()
        .into_iter()
        .filter(|x| *x != "-9223372036854775808")
    {
        queries.push(format!("SELECT abs({x})"));
    }
    assert_eq!(same_all(&db, &queries), 3 * operands().len() - 1);
}

#[test]
fn two_argument_functions_match_the_reference() {
    let dir = TempDir::new("function-two");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["coalesce", "ifnull", "nullif"] {
        for left in operands() {
            for right in operands() {
                queries.push(format!("SELECT {name}({left}, {right})"));
            }
        }
    }
    assert_eq!(
        same_all(&db, &queries),
        3 * operands().len() * operands().len()
    );
}

#[test]
fn iif_and_coalesce_with_more_arguments_match_the_reference() {
    let dir = TempDir::new("function-three");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for condition in operands() {
        queries.push(format!("SELECT iif({condition}, 'yes', 'no')"));
        queries.push(format!("SELECT iif({condition}, NULL, 2)"));
    }
    queries.push("SELECT coalesce(NULL, NULL, NULL, 4)".to_string());
    queries.push("SELECT coalesce(NULL, 'b', NULL, 4)".to_string());
    for sql in [
        "SELECT iif(1, 'a')",
        "SELECT iif(0, 'a')",
        "SELECT iif(NULL, 'a')",
        "SELECT iif(0, 1, 0, 2)",
        "SELECT iif(0, 1, 1, 2)",
        "SELECT iif(0, 1, 0, 2, 3)",
        "SELECT iif(0, 1, 1, 2, 3)",
        "SELECT iif(0, 1, 0, 2, 3, 4)",
    ] {
        queries.push(sql.to_string());
    }
    same_all(&db, &queries);
}

#[test]
fn errors_match_the_reference() {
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
        "SELECT iif()",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn functions_over_columns_and_aggregates_match_the_reference() {
    let twins = Twins::new(
        "function-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, i INTEGER, r REAL, tx TEXT, b BLOB, n NUMERIC); \
         INSERT INTO t VALUES (1, 10, 2.5, '7', x'31', '4'), (2, -3, 0.0, 'abc', NULL, 'x'), \
         (3, 9223372036854775807, -1.5, '', x'6162', 5), (4, NULL, 1e300, ' 4 ', 2.0, NULL);",
    );
    same(
        &twins.ours,
        &[
            "SELECT id, typeof(i), typeof(r), typeof(tx), typeof(b), typeof(n) FROM t ORDER BY id",
            "SELECT id, abs(i), abs(r), abs(tx), abs(b), abs(n) FROM t ORDER BY id",
            "SELECT id, length(tx), length(b), length(i), length(r) FROM t ORDER BY id",
            "SELECT id, coalesce(i, tx, 0), ifnull(n, r), nullif(tx, 'abc') FROM t ORDER BY id",
            "SELECT id, iif(i > 5, 'big', 'small') FROM t ORDER BY id",
            "SELECT abs(sum(i)) FROM t WHERE i < 100",
            "SELECT coalesce(max(i), 0) FROM t",
        ],
    );
    twins.compare(&["t"]);
}
