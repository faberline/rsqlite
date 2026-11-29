//! `IN`, `BETWEEN` and `CASE`, compared with the reference program.

use crate::differential::{rsqlite_rows, same_all};
use crate::reference::{self, TempDir};
use std::path::PathBuf;

/// One table per column affinity, and the untyped column.
const COLUMN_TABLES: [&str; 5] = ["ti", "tt", "tr", "tn", "tb"];

/// The values of the tests: each class of value, with its edge cases.
const VALUES: [&str; 12] = [
    "NULL", "0", "5", "-1", "1.5", "5.0", "'5'", "' 5 '", "'abc'", "''", "x'35'", "x''",
];

fn db(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(name);
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE ti(a INTEGER)").unwrap();
    reference::exec(&db, "CREATE TABLE tt(a TEXT)").unwrap();
    reference::exec(&db, "CREATE TABLE tr(a REAL)").unwrap();
    reference::exec(&db, "CREATE TABLE tn(a NUMERIC)").unwrap();
    reference::exec(&db, "CREATE TABLE tb(a)").unwrap();
    // SQLite stores each value by the affinity of its column.
    for table in COLUMN_TABLES {
        let rows = "(NULL), (0), (5), (7), (1.5), ('5'), (' 5 '), ('abc'), (x'35')";
        reference::exec(&db, &format!("INSERT INTO {table}(a) VALUES {rows}")).unwrap();
    }
    (dir, db)
}

#[test]
fn in_matches_the_reference() {
    let (_dir, db) = db("predicate-in");
    let lists = [
        "(5)",
        "('5')",
        "(5, 7)",
        "(NULL)",
        "(1, NULL)",
        "(5, NULL)",
        "(' 5 ')",
        "(x'35')",
        "(1.5, 'abc')",
        "()",
    ];
    let mut queries = Vec::new();
    for op in ["IN", "NOT IN"] {
        for list in lists {
            for table in COLUMN_TABLES {
                queries.push(format!(
                    "SELECT a, a {op} {list} FROM {table} ORDER BY rowid"
                ));
            }
            for value in VALUES {
                queries.push(format!("SELECT {value} {op} {list}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn between_matches_the_reference() {
    let (_dir, db) = db("predicate-between");
    let pairs = [
        "1 AND 5",
        "'5' AND 7",
        "5 AND 5",
        "NULL AND 9",
        "0 AND NULL",
        "6 AND 1",
        "'a' AND 'b'",
        "x'30' AND x'40'",
        "1.5 AND 5.0",
    ];
    let mut queries = Vec::new();
    for op in ["BETWEEN", "NOT BETWEEN"] {
        for pair in pairs {
            for table in COLUMN_TABLES {
                queries.push(format!(
                    "SELECT a, a {op} {pair} FROM {table} ORDER BY rowid"
                ));
            }
            for value in VALUES {
                queries.push(format!("SELECT {value} {op} {pair}"));
            }
        }
    }
    queries.push("SELECT 1 BETWEEN 0 AND 2 AND 1".into());
    queries.push("SELECT 5 BETWEEN 1 AND 2 + 4".into());
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn case_matches_the_reference() {
    let (_dir, db) = db("predicate-case");
    // `X` stands for the operand: the column `a`, or a literal.
    let cases = [
        "CASE WHEN X THEN 'y' ELSE 'n' END",
        "CASE WHEN X THEN 'y' END",
        "CASE WHEN X = 5 THEN 'five' WHEN X > 5 THEN 'big' ELSE 'other' END",
        "CASE X WHEN 5 THEN 'five' WHEN '5' THEN 'text five' WHEN NULL THEN 'null' ELSE 'other' END",
        "CASE X WHEN 5 THEN 'five' END",
        "CASE X WHEN 1.5 THEN 'x' WHEN 'abc' THEN 'y' ELSE X END",
        "CASE WHEN NULL THEN 1 ELSE 2 END",
        "CASE NULL WHEN NULL THEN 1 ELSE 2 END",
        "CASE 1 WHEN 1 THEN 'a' WHEN 1/0 THEN 'b' END",
        "CASE WHEN X IS NULL THEN 'null' WHEN X > 1 THEN 1 ELSE 'text' END",
    ];
    let mut queries = Vec::new();
    for case in cases {
        for table in COLUMN_TABLES {
            let column = case.replace('X', "a");
            queries.push(format!("SELECT {column} FROM {table} ORDER BY rowid"));
        }
        for literal in ["5", "'5'", "NULL", "1.5", "x'35'"] {
            queries.push(format!("SELECT {}", case.replace('X', literal)));
        }
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn in_and_case_work_in_every_clause() {
    let dir = TempDir::new("predicate-clauses");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE m(id INTEGER PRIMARY KEY, a, b)").unwrap();
    reference::exec(
        &db,
        "INSERT INTO m VALUES (1, 5, 'x'), (2, 7, 'y'), (3, NULL, 'x')",
    )
    .unwrap();
    let queries: Vec<String> = [
        "SELECT id FROM m WHERE a IN (5, 7) ORDER BY id",
        "SELECT id FROM m WHERE a NOT IN (5) ORDER BY id",
        "SELECT id FROM m WHERE a BETWEEN 6 AND 8",
        "SELECT CASE WHEN a > 5 THEN b ELSE 'low' END FROM m ORDER BY id",
        "SELECT id FROM m ORDER BY CASE WHEN b = 'x' THEN 0 ELSE 1 END, id",
        "SELECT max(a) IN (7, 8), max(a) BETWEEN 1 AND 9, CASE WHEN max(a) = 7 THEN 'seven' ELSE 'no' END FROM m",
    ]
    .map(String::from)
    .into();
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn a_subquery_and_bad_case_are_errors() {
    let dir = TempDir::new("predicate-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    // The reference accepts `IN (SELECT ...)`; rsqlite says it is unsupported.
    let error = rsqlite_rows(&db, "SELECT 1 IN (SELECT 1)").expect_err("an error");
    assert!(error.contains("a subquery"), "{error}");
    for sql in ["SELECT CASE END", "SELECT CASE WHEN 1 END"] {
        assert!(rsqlite_rows(&db, sql).is_err(), "{sql}");
        assert!(reference::query(&db, sql).is_err(), "{sql}");
    }
}
