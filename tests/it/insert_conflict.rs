//! `INSERT OR <action>` and `REPLACE INTO`, compared with the reference program.

use crate::write::Twins;
use rsqlite::{Database, Value};

/// The table of most tests: a rowid, a `UNIQUE` column, a `NOT NULL` column
/// with a default, and a `CHECK`.
const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER UNIQUE, \
b TEXT NOT NULL DEFAULT 'd', c INTEGER CHECK (c IS NULL OR c < 100)); \
INSERT INTO t VALUES (1, 10, 'x', 1), (2, 20, 'y', 2), (3, 30, 'z', 3);";

/// The number of rows of `t`.
fn count(db: &mut Database) -> Value {
    db.query("SELECT count(*) FROM t").unwrap().rows[0][0].clone()
}

#[test]
fn replace_on_the_rowid() {
    let twins = Twins::new("insert_conflict_rowid", SETUP);
    assert!(twins.step("REPLACE INTO t VALUES (2, 21, 'r', 5)"));
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES (3, 31, 'r2', NULL)"));
    twins.compare(&["t"]);
}

#[test]
fn replace_on_a_unique_index() {
    let twins = Twins::new("insert_conflict_unique", SETUP);
    // The row 1 has the value 10 of the `UNIQUE` column: it leaves.
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES (9, 10, 'n', 1)"));
    twins.compare(&["t"]);
}

#[test]
fn replace_on_two_conflicts_deletes_both_rows() {
    let twins = Twins::new("insert_conflict_two", SETUP);
    // The rowid 1 and the value 20 of row 2 are two different rows: both leave.
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES (1, 20, 'both', 1)"));
    twins.compare(&["t"]);
}

#[test]
fn replace_with_no_rowid_and_a_unique_conflict() {
    let twins = Twins::new("insert_conflict_no_rowid", SETUP);
    assert!(twins.step("INSERT OR REPLACE INTO t(a, b) VALUES (30, 'q')"));
    twins.compare(&["t"]);
}

#[test]
fn replace_many_rows_in_one_statement() {
    let twins = Twins::new("insert_conflict_many", SETUP);
    assert!(twins
        .step("INSERT OR REPLACE INTO t VALUES (1, 10, 'a', 1), (1, 11, 'b', 1), (4, 11, 'c', 1)"));
    twins.compare(&["t"]);
}

#[test]
fn ignore_skips_the_conflicting_row_only() {
    let twins = Twins::new("insert_conflict_ignore", SETUP);
    assert!(twins.step(
        "INSERT OR IGNORE INTO t VALUES (4, 40, 'ok', 1), (2, 99, 'dup', 1), \
(5, 20, 'dup2', 1), (6, 60, 'ok2', 1)"
    ));
    twins.compare(&["t"]);
}

#[test]
fn ignore_skips_not_null_and_check() {
    let twins = Twins::new("insert_conflict_ignore_checks", SETUP);
    assert!(twins.step(
        "INSERT OR IGNORE INTO t VALUES (7, 70, NULL, 1), (8, 80, 'ok', 500), (9, 90, 'ok', 1)"
    ));
    twins.compare(&["t"]);
}

#[test]
fn replace_with_not_null_uses_the_default() {
    let twins = Twins::new("insert_conflict_default", SETUP);
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES (7, 70, NULL, 1)"));
    twins.compare(&["t"]);
    // A column without a default has no value to use: the statement fails.
    let twins = Twins::new(
        "insert_conflict_no_default",
        "CREATE TABLE n(a INTEGER NOT NULL); INSERT INTO n VALUES (1);",
    );
    assert!(!twins.step("INSERT OR REPLACE INTO n VALUES (NULL)"));
    twins.compare(&["n"]);
}

#[test]
fn replace_with_a_failed_check_is_an_error() {
    let twins = Twins::new("insert_conflict_check", SETUP);
    assert!(!twins.step("INSERT OR REPLACE INTO t VALUES (7, 70, 'x', 500)"));
    assert!(!twins.step("INSERT OR BOGUS INTO t VALUES (1)"));
    twins.compare(&["t"]);
}

#[test]
fn abort_undoes_the_whole_statement() {
    let twins = Twins::new("insert_conflict_abort", SETUP);
    assert!(!twins.step("INSERT OR ABORT INTO t VALUES (4, 40, 'ok', 1), (1, 99, 'dup', 1)"));
    twins.compare(&["t"]);
    assert!(!twins.step("INSERT INTO t VALUES (4, 40, 'ok', 1), (1, 99, 'dup', 1)"));
    twins.compare(&["t"]);
}

#[test]
fn fail_keeps_the_rows_before_the_error() {
    let twins = Twins::new("insert_conflict_fail", SETUP);
    assert!(!twins.step(
        "INSERT OR FAIL INTO t VALUES (4, 40, 'ok', 1), (1, 99, 'dup', 1), (5, 50, 'later', 1)"
    ));
    twins.compare(&["t"]);
}

#[test]
fn fail_in_a_transaction_keeps_the_rows_and_the_transaction() {
    let twins = Twins::new("insert_conflict_fail_txn", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("INSERT INTO t VALUES (4, 40, 'p', 1)").unwrap();
    let error = db
        .query("INSERT OR FAIL INTO t VALUES (5, 50, 'q', 1), (1, 99, 'dup', 1)")
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed: t.id"));
    // The rows before the error stay, and the transaction is still open.
    assert_eq!(count(&mut db), Value::Integer(5));
    db.query("ROLLBACK").unwrap();
    assert_eq!(count(&mut db), Value::Integer(3));
}

#[test]
fn rollback_in_a_transaction_ends_the_transaction() {
    let twins = Twins::new("insert_conflict_rollback_txn", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("INSERT INTO t VALUES (4, 40, 'p', 1)").unwrap();
    let error = db
        .query("INSERT OR ROLLBACK INTO t VALUES (1, 99, 'dup', 1)")
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed: t.id"));
    // The row 4 is gone, and the transaction is over: a new BEGIN works.
    assert_eq!(count(&mut db), Value::Integer(3));
    db.query("BEGIN").unwrap();
    db.query("COMMIT").unwrap();
    let error = db
        .query("INSERT OR ROLLBACK INTO t VALUES (1, 99, 'dup', 1)")
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed: t.id"));
    drop(db);
    assert!(crate::reference::exec(
        &twins.theirs,
        "BEGIN; INSERT INTO t VALUES (4, 40, 'p', 1); \
INSERT OR ROLLBACK INTO t VALUES (1, 99, 'dup', 1);",
    )
    .is_err());
    twins.compare(&["t"]);
}

#[test]
fn rollback_with_a_not_null_error() {
    let twins = Twins::new(
        "insert_conflict_rollback_null",
        "CREATE TABLE n(a INTEGER NOT NULL); INSERT INTO n VALUES (1);",
    );
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("INSERT INTO n VALUES (2)").unwrap();
    let error = db
        .query("INSERT OR ROLLBACK INTO n VALUES (NULL)")
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("NOT NULL constraint failed: n.a"));
    assert_eq!(
        db.query("SELECT count(*) FROM n").unwrap().rows[0][0],
        Value::Integer(1)
    );
    db.query("BEGIN").unwrap();
    db.query("COMMIT").unwrap();
    drop(db);
    assert!(crate::reference::exec(
        &twins.theirs,
        "BEGIN; INSERT INTO n VALUES (2); INSERT OR ROLLBACK INTO n VALUES (NULL);",
    )
    .is_err());
    twins.compare(&["n"]);
}

#[test]
fn replace_and_ignore_with_a_gap_in_the_rowids() {
    let twins = Twins::new(
        "insert_conflict_gap",
        "CREATE TABLE g(id INTEGER PRIMARY KEY, v TEXT); INSERT INTO g VALUES (1, 'a'), (5, 'b');",
    );
    // The rowid 3 is free and lies between the rowids 1 and 5.
    assert!(twins.step("INSERT OR IGNORE INTO g VALUES (3, 'c'), (5, 'd')"));
    assert!(twins.step("INSERT OR REPLACE INTO g VALUES (3, 'e'), (5, 'f')"));
    twins.compare(&["g"]);
}

#[test]
fn integrity_check_after_a_replace_of_200_rows() {
    let rows: String = (1..=200)
        .map(|i| format!("INSERT INTO big VALUES ({i}, {}, 'v{i}');", i * 3))
        .collect();
    let setup =
        format!("CREATE TABLE big(id INTEGER PRIMARY KEY, u INTEGER UNIQUE, s TEXT);{rows}");
    let twins = Twins::new("insert_conflict_big", &setup);
    assert!(twins.step(
        "INSERT OR REPLACE INTO big SELECT id + 100, u + 3, 'r' || id FROM big WHERE id % 3 = 0"
    ));
    twins.compare(&["big"]);
}

#[test]
fn an_index_made_by_create_index_is_used() {
    let twins = Twins::new(
        "insert_conflict_index",
        "CREATE TABLE x(a, b); CREATE UNIQUE INDEX xi ON x(a, b); \
INSERT INTO x VALUES (1, 1), (1, 2);",
    );
    assert!(twins.step("INSERT OR REPLACE INTO x VALUES (1, 2)"));
    assert!(twins.step("INSERT OR IGNORE INTO x VALUES (1, 1)"));
    // A NULL never conflicts: both rows are new.
    assert!(twins.step("INSERT OR REPLACE INTO x VALUES (NULL, 2), (NULL, 2)"));
    twins.compare(&["x"]);
}

#[test]
fn error_messages_are_the_same() {
    let twins = Twins::new("insert_conflict_messages", SETUP);
    // The rowid, a `UNIQUE` value, a `NOT NULL` and a `CHECK`.
    assert!(!twins.step("INSERT INTO t VALUES (1, 99, 'dup', 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (4, 10, 'dup', 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (4, 40, NULL, 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (4, 40, 'x', 500)"));
    twins.compare(&["t"]);
}
