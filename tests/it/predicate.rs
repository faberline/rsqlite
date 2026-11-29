//! `IN`, `BETWEEN` and `CASE`, compared with the reference program.

use crate::differential::{rsqlite_rows, same_all};
use crate::reference::{self, TempDir};
use rsqlite::Database;
use std::path::PathBuf;

/// The tables of the tests, one for each affinity. Each holds the same rows.
const TABLES: [&str; 5] = ["ti", "tt", "tr", "tn", "tb"];

/// The values of the tests: each class of value, with its edge cases.
fn values() -> Vec<&'static str> {
    vec![
        "NULL", "0", "5", "-1", "1.5", "5.0", "'5'", "' 5 '", "'abc'", "''", "x'35'", "x''",
    ]
}

/// A database with one table of each affinity, and the same nine rows in each.
fn db(dir_name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(dir_name);
    let db = dir.file("a.db");
    let types = ["INTEGER", "TEXT", "REAL", "NUMERIC", ""];
    for (table, column_type) in TABLES.iter().zip(types) {
        reference::exec(&db, &format!("CREATE TABLE {table}(a {column_type})")).unwrap();
        reference::exec(
            &db,
            &format!(
                "INSERT INTO {table}(a) VALUES (NULL), (0), (5), (7), (1.5), ('5'), (' 5 '), ('abc'), (x'35')"
            ),
        )
        .unwrap();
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
            for table in TABLES {
                queries.push(format!(
                    "SELECT a, a {op} {list} FROM {table} ORDER BY rowid"
                ));
            }
            for value in values() {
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
            for table in TABLES {
                queries.push(format!(
                    "SELECT a, a {op} {pair} FROM {table} ORDER BY rowid"
                ));
            }
            for value in values() {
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
    // `{a}` is the column in a table, and the literal in a `SELECT` without one.
    let templates = [
        "CASE WHEN {a} THEN 'y' ELSE 'n' END",
        "CASE WHEN {a} THEN 'y' END",
        "CASE WHEN {a} = 5 THEN 'five' WHEN {a} > 5 THEN 'big' ELSE 'other' END",
        "CASE {a} WHEN 5 THEN 'five' WHEN '5' THEN 'text five' WHEN NULL THEN 'null' ELSE 'other' END",
        "CASE {a} WHEN 5 THEN 'five' END",
        "CASE {a} WHEN 1.5 THEN 'x' WHEN 'abc' THEN 'y' ELSE {a} END",
        "CASE WHEN NULL THEN 1 ELSE 2 END",
        "CASE NULL WHEN NULL THEN 1 ELSE 2 END",
        "CASE 1 WHEN 1 THEN 'a' WHEN 1/0 THEN 'b' END",
        "CASE WHEN {a} IS NULL THEN 'null' WHEN {a} > 1 THEN 1 ELSE 'text' END",
    ];
    let mut queries = Vec::new();
    for template in templates {
        for table in TABLES {
            queries.push(format!(
                "SELECT {} FROM {table} ORDER BY rowid",
                template.replace("{a}", "a")
            ));
        }
        for literal in ["5", "'5'", "NULL", "1.5", "x'35'"] {
            queries.push(format!("SELECT {}", template.replace("{a}", literal)));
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
        "SELECT id FROM m WHERE a BETWEEN 6 AND 8 ORDER BY id",
        "SELECT CASE WHEN a > 5 THEN b ELSE 'low' END FROM m ORDER BY id",
        "SELECT id FROM m ORDER BY CASE WHEN b = 'x' THEN 0 ELSE 1 END, id",
        "SELECT max(a) IN (7, 8), max(a) BETWEEN 1 AND 9, CASE WHEN max(a) = 7 THEN 'seven' ELSE 'no' END FROM m",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn a_subquery_and_bad_case_are_errors() {
    let (_dir, db) = db("predicate-errors");
    // The reference accepts `IN (SELECT ...)`, so only rsqlite's error is checked.
    let mut database = Database::open(&db).unwrap();
    let error = database.query("SELECT 1 IN (SELECT 1)").unwrap_err();
    assert!(error.to_string().contains("a subquery"), "{error}");
    for sql in ["SELECT CASE END", "SELECT CASE WHEN 1 END"] {
        assert!(rsqlite_rows(&db, sql).is_err(), "{sql}");
        assert!(reference::query(&db, sql).is_err(), "{sql}");
    }
}
