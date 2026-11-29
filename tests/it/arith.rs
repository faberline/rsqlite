//! Arithmetic operators, compared with the reference program.

use crate::differential::{same, same_all};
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
    ]
}

#[test]
fn binary_operators_match_the_reference() {
    let dir = TempDir::new("arith-binary");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for op in ["+", "-", "*", "/", "%"] {
        for left in operands() {
            for right in operands() {
                queries.push(format!("SELECT {left} {op} {right}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 5 * 24 * 24);
}

/// The counts of a shift: the edges of the 64-bit range and a negative count.
fn shift_counts() -> Vec<&'static str> {
    vec!["64", "63", "65", "-64", "-63", "-65", "100"]
}

#[test]
fn bit_and_concat_operators_match_the_reference() {
    let dir = TempDir::new("arith-bits");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for op in ["||", "&", "|", "<<", ">>"] {
        for left in operands() {
            for right in operands() {
                queries.push(format!("SELECT {left} {op} {right}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 5 * 24 * 24);

    let mut shifts = Vec::new();
    for op in ["<<", ">>"] {
        for left in [
            "1",
            "-1",
            "5",
            "-5",
            "9223372036854775807",
            "-9223372036854775808",
            "2.5",
            "NULL",
            "'3'",
        ] {
            for count in shift_counts() {
                shifts.push(format!("SELECT {left} {op} {count}"));
            }
        }
    }
    assert_eq!(same_all(&db, &shifts), 2 * 9 * 7);
}

#[test]
fn the_prefix_not_matches_the_reference() {
    let dir = TempDir::new("arith-not");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for x in operands() {
        // A space after each sign: `--` starts an SQL comment.
        queries.push(format!("SELECT ~ {x}"));
        queries.push(format!("SELECT ~({x})"));
        queries.push(format!("SELECT ~ ~ {x}"));
        queries.push(format!("SELECT ~ - {x}"));
    }
    same_all(&db, &queries);
}

#[test]
fn the_sign_matches_the_reference() {
    let dir = TempDir::new("arith-sign");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for x in operands() {
        // A space after each sign: `--` starts an SQL comment.
        queries.push(format!("SELECT - {x}"));
        queries.push(format!("SELECT + {x}"));
        queries.push(format!("SELECT - - {x}"));
        queries.push(format!("SELECT -({x})"));
    }
    same_all(&db, &queries);
}

#[test]
fn precedence_matches_the_reference() {
    let dir = TempDir::new("arith-precedence");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    same(
        &db,
        &[
            "SELECT 1 + 2 * 3",
            "SELECT (1 + 2) * 3",
            "SELECT 10 - 4 - 3",
            "SELECT 100 / 10 / 5",
            "SELECT 2 * 3 % 4",
            "SELECT 1 + 1 = 2",
            "SELECT 2 = 1 + 1",
            "SELECT 1 < 2 + 3",
            "SELECT -2 * 3",
            "SELECT - 2 + 3",
            "SELECT 5 - -2",
            "SELECT 5 + +2",
            "SELECT 1 + 2 AND 0",
            "SELECT 7 AND 2 * 3",
            "SELECT 2 * 3 || 4",
            "SELECT 1 || 2 * 3",
            "SELECT 6 & 3 + 1",
            "SELECT 1 + 2 & 3",
            "SELECT 3 < 1 & 2",
            "SELECT 1 & 3 < 2",
            "SELECT 1 | 2 & 3",
            "SELECT 1 << 2 >> 1",
            "SELECT ~1 || 2",
            "SELECT ~ -1",
            "SELECT 1 = 3 & 1",
            "SELECT 1 || 2 AND 0",
        ],
    );
}

#[test]
fn columns_where_update_and_insert_match_the_reference() {
    let twins = Twins::new(
        "arith-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b REAL, c TEXT, d); \
         INSERT INTO t VALUES (1, 10, 2.5, '7', NULL), (2, -3, 0.0, 'abc', x'31'), \
         (3, 9223372036854775807, -1.5, '', 5), (4, 0, 1e300, ' 4 ', 2.0);",
    );
    same(
        &twins.ours,
        &[
            "SELECT id, a + 1, a - b, a * b, a / b, a % b, c + 1, -a, -c, d * 2 FROM t ORDER BY id",
            "SELECT id FROM t WHERE a + 1 > 5 ORDER BY id",
            "SELECT id FROM t WHERE a % 2 = 0 ORDER BY id",
            "SELECT id FROM t WHERE -a < 0 ORDER BY id",
            "SELECT id FROM t ORDER BY a * -1",
            "SELECT id, a + b AS s FROM t ORDER BY s",
            "SELECT id, a & 6, a | 1, a << 2, a >> 1, ~a, c || 'x', a || b, d || c, b & 3 FROM t ORDER BY id",
            "SELECT id FROM t WHERE a & 1 = 0 ORDER BY id",
            "SELECT id FROM t WHERE c || a = '7' || a ORDER BY id",
            "SELECT id FROM t WHERE ~a < 0 ORDER BY id",
            "SELECT id FROM t ORDER BY a << 1, id",
        ],
    );
    for sql in [
        "UPDATE t SET a = a + 1 WHERE id = 1",
        "UPDATE t SET b = b * 2, c = c + 1 WHERE id < 3",
        "UPDATE t SET d = -a WHERE a % 2 = 0",
        "UPDATE t SET a = a * 3 WHERE id = 3",
        "INSERT INTO t(id, a, b, c, d) VALUES (10, 6 * 7, 1 / 2, 8 % 3, -(2 + 3))",
        "INSERT INTO t(id, a) VALUES (11, 9223372036854775807 + 1)",
        "INSERT INTO t(id, a) VALUES (12, 1 / 0)",
        "UPDATE t SET a = a | 4 WHERE id = 1",
        "UPDATE t SET c = c || '!' WHERE id < 3",
        "UPDATE t SET d = ~a WHERE id = 2",
        "UPDATE t SET a = a << 1 WHERE id = 4",
        "INSERT INTO t(id, a, b, c, d) VALUES (20, 6 & 3, 1 | 2, 'a' || 'b', ~5)",
        "INSERT INTO t(id, a) VALUES (21, 1 << 64)",
    ] {
        assert!(twins.step(sql), "{sql}");
    }
    twins.compare(&["t"]);
}
