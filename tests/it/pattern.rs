//! LIKE and GLOB, compared with the reference program.

use crate::differential::{same, same_all, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;

/// The values of the tests: each class of value, with its edge cases.
fn values() -> Vec<&'static str> {
    vec![
        "NULL", "''", "'abc'", "'ABC'", "'a%c'", "'a_c'", "'é'", "'É'", "'日本'", "12", "1.5",
        "x'6162'",
    ]
}

/// The patterns of the tests.
fn patterns() -> Vec<&'static str> {
    vec![
        "'a%'", "'%c'", "'a_c'", "'%'", "''", "'_'", "'[a-c]*'", "'[^a]*'", "'[a'", "'*'", "'?'",
        "NULL", "'é'", "'É'", "'__'", "'1%'", "'1.?'",
    ]
}

/// The rows of the table of the tests of a whole query: each row has an id.
fn table_setup() -> &'static str {
    "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b);
     INSERT INTO t VALUES (1, 'abc', 10), (2, 'ABC', 20), (3, 'a%c', NULL),
                          (4, NULL, 40), (5, 'é', 50), (6, '日本', 60), (7, '', 70);"
}

#[test]
fn like_and_glob_match_the_reference() {
    let dir = TempDir::new("pattern-grid");
    let db = dir.file("z.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for value in values() {
        for pattern in patterns() {
            for op in ["LIKE", "NOT LIKE", "GLOB", "NOT GLOB"] {
                queries.push(format!("SELECT {value} {op} {pattern}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 12 * 17 * 4);
}

#[test]
fn like_with_escape_matches_the_reference() {
    let dir = TempDir::new("pattern-escape");
    let db = dir.file("z.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let cases = [
        ("'a\\%c'", "'\\'"),
        ("'a\\_c'", "'\\'"),
        ("'a%c'", "'%'"),
        ("'a%%c'", "'%'"),
        ("'a_c'", "'_'"),
        ("'a__c'", "'_'"),
        ("'abc\\'", "'\\'"),
        ("'%'", "NULL"),
        ("'a%'", "'a'"),
        ("'é%'", "'é'"),
        ("'\\1'", "1"),
    ];
    let mut queries = Vec::new();
    for value in values() {
        for (pattern, escape) in cases {
            for op in ["LIKE", "NOT LIKE"] {
                queries.push(format!("SELECT {value} {op} {pattern} ESCAPE {escape}"));
            }
        }
    }
    same_all(&db, &queries);
}

#[test]
fn a_bad_escape_gives_the_error_of_the_reference() {
    let dir = TempDir::new("pattern-bad-escape");
    let db = dir.file("z.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    for sql in [
        "SELECT 'a' LIKE 'a' ESCAPE 'ab'",
        "SELECT 'a' LIKE 'a' ESCAPE ''",
        "SELECT NULL LIKE 'a' ESCAPE 'ab'",
        "SELECT 'a' LIKE 'a' ESCAPE 12",
        "SELECT 'a' LIKE 'a' ESCAPE 1.5",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn the_operators_in_a_query_match_the_reference() {
    let dir = TempDir::new("pattern-query");
    let db = dir.file("t.db");
    reference::exec(&db, table_setup()).unwrap();
    same(
        &db,
        &[
            "SELECT id FROM t WHERE a LIKE 'a%' ORDER BY id",
            "SELECT id FROM t WHERE a NOT LIKE 'a%' ORDER BY id",
            "SELECT id FROM t WHERE a GLOB 'a*' ORDER BY id",
            "SELECT id FROM t WHERE a NOT GLOB 'a*' ORDER BY id",
            "SELECT id, a LIKE '_' FROM t ORDER BY id",
            "SELECT id FROM t WHERE b LIKE '2%' ORDER BY id",
            "SELECT id FROM t WHERE a LIKE a ORDER BY id",
            "SELECT id FROM t WHERE a LIKE 'A%' AND b > 10 ORDER BY id",
            "SELECT id FROM t WHERE NOT a LIKE 'a%' ORDER BY id",
            "SELECT id FROM t WHERE a || 'x' LIKE '%cx' ORDER BY id",
            "SELECT id FROM t WHERE a LIKE 'a' || '%' ORDER BY id",
            "SELECT id FROM t ORDER BY a LIKE 'a%', id",
            "SELECT max(a) LIKE 'a%' FROM t",
            "SELECT count(*) FROM t WHERE a LIKE '%'",
        ],
    );
}

#[test]
fn a_change_with_a_pattern_matches_the_reference() {
    let twins = Twins::new(
        "pattern-change",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b)",
    );
    for sql in [
        "INSERT INTO t VALUES (1, 'abc', 10)",
        "INSERT INTO t VALUES (2, 'ABC', 20)",
        "INSERT INTO t VALUES (3, 'a%c', NULL)",
        "INSERT INTO t VALUES (4, NULL, 40)",
        "INSERT INTO t VALUES (5, 'é', 50)",
        "INSERT INTO t VALUES (6, '日本', 60)",
        "INSERT INTO t VALUES (7, '', 70)",
    ] {
        assert!(twins.step(sql));
    }
    assert!(twins.step("DELETE FROM t WHERE a LIKE 'a%'"));
    assert!(twins.step("UPDATE t SET b = 0 WHERE a GLOB '[A-Z]*'"));
    twins.compare(&["t"]);
}
