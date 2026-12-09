//! `UPDATE OR <action>`, compared with the reference program.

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
fn replace_on_a_unique_value() {
    let twins = Twins::new("update_conflict_unique", SETUP);
    // Row 1 takes the value 20 of row 2: row 2 leaves.
    assert!(twins.step("UPDATE OR REPLACE t SET a = 20 WHERE id = 1"));
    twins.compare(&["t"]);
}

#[test]
fn replace_on_the_new_rowid() {
    let twins = Twins::new("update_conflict_rowid", SETUP);
    // Row 1 moves to the rowid 3: the old row 3 leaves.
    assert!(twins.step("UPDATE OR REPLACE t SET id = 3 WHERE id = 1"));
    twins.compare(&["t"]);
}

#[test]
fn replace_on_two_conflicts_deletes_both_rows() {
    let twins = Twins::new("update_conflict_two", SETUP);
    // The rowid 3 and the value 20 of row 2 are two different rows: both leave.
    assert!(twins.step("UPDATE OR REPLACE t SET id = 3, a = 20 WHERE id = 1"));
    twins.compare(&["t"]);
}

#[test]
fn replace_deletes_a_row_that_the_scan_has_not_reached() {
    let twins = Twins::new("update_conflict_scan", SETUP);
    // Row 1 gets a = 20 and deletes row 2; the scan still holds row 2 and skips it.
    assert!(twins.step("UPDATE OR REPLACE t SET a = a + 10 WHERE id <= 2"));
    twins.compare(&["t"]);
}

#[test]
fn replace_with_not_null_uses_the_default() {
    let twins = Twins::new("update_conflict_default", SETUP);
    assert!(twins.step("UPDATE OR REPLACE t SET b = NULL WHERE id = 2"));
    let mut db = Database::open(&twins.ours).unwrap();
    assert_eq!(
        db.query("SELECT b FROM t WHERE id = 2").unwrap().rows[0][0],
        Value::Text("d".into())
    );
    drop(db);
    twins.compare(&["t"]);

    let twins = Twins::new(
        "update_conflict_default_n",
        "CREATE TABLE n(a INTEGER NOT NULL); INSERT INTO n VALUES (1);",
    );
    assert!(!twins.step("UPDATE OR REPLACE n SET a = NULL"));
    twins.compare(&["n"]);
}

#[test]
fn replace_with_a_failed_check_is_an_error() {
    let twins = Twins::new("update_conflict_check", SETUP);
    assert!(!twins.step("UPDATE OR REPLACE t SET c = 500 WHERE id = 1"));
    assert!(!twins.step("UPDATE OR BOGUS t SET c = 1"));
    twins.compare(&["t"]);
}

#[test]
fn ignore_leaves_the_conflicting_row_unchanged() {
    let twins = Twins::new("update_conflict_ignore", SETUP);
    // Rows 1 and 3 would take the value 20 of row 2: no row changes.
    assert!(twins.step("UPDATE OR IGNORE t SET a = 20 WHERE id IN (1, 3)"));
    // Rows 1 and 2 conflict on the rowid and stay; row 3 becomes row 4.
    assert!(twins.step("UPDATE OR IGNORE t SET id = id + 1"));
    twins.compare(&["t"]);
}

#[test]
fn ignore_skips_not_null_and_check() {
    let twins = Twins::new("update_conflict_ignore_skip", SETUP);
    assert!(twins.step("UPDATE OR IGNORE t SET b = NULL WHERE id = 1"));
    assert!(twins.step("UPDATE OR IGNORE t SET c = 500 WHERE id = 2"));
    assert!(twins.step("UPDATE OR IGNORE t SET c = c + 1"));
    twins.compare(&["t"]);
}

#[test]
fn abort_undoes_the_whole_statement() {
    let twins = Twins::new("update_conflict_abort", SETUP);
    // Row 1 gets 11 first; row 2 would get 30 (the value of row 3) and fails.
    assert!(
        !twins.step("UPDATE OR ABORT t SET a = CASE id WHEN 1 THEN 11 ELSE 30 END WHERE id <= 2")
    );
    assert!(!twins.step("UPDATE t SET a = CASE id WHEN 1 THEN 11 ELSE 30 END WHERE id <= 2"));
    twins.compare(&["t"]);
}

#[test]
fn fail_keeps_the_rows_before_the_error() {
    let twins = Twins::new("update_conflict_fail", SETUP);
    assert!(
        !twins.step("UPDATE OR FAIL t SET a = CASE id WHEN 1 THEN 11 ELSE 30 END WHERE id <= 2")
    );
    let mut db = Database::open(&twins.ours).unwrap();
    assert_eq!(
        db.query("SELECT a FROM t WHERE id = 1").unwrap().rows[0][0],
        Value::Integer(11)
    );
    assert_eq!(
        db.query("SELECT a FROM t WHERE id = 2").unwrap().rows[0][0],
        Value::Integer(20)
    );
    drop(db);
    twins.compare(&["t"]);
}

#[test]
fn fail_in_a_transaction_keeps_the_rows_and_the_transaction() {
    let twins = Twins::new("update_conflict_fail_txn", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("UPDATE t SET b = 'p' WHERE id = 3").unwrap();
    let error = db
        .query("UPDATE OR FAIL t SET a = CASE id WHEN 1 THEN 11 ELSE 30 END WHERE id <= 2")
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed: t.a"));
    // Row 1 keeps its change, row 3 keeps its change, and the transaction is open.
    assert_eq!(
        db.query("SELECT a FROM t WHERE id = 1").unwrap().rows[0][0],
        Value::Integer(11)
    );
    assert_eq!(
        db.query("SELECT b FROM t WHERE id = 3").unwrap().rows[0][0],
        Value::Text("p".into())
    );
    db.query("ROLLBACK").unwrap();
    assert_eq!(
        db.query("SELECT a FROM t WHERE id = 1").unwrap().rows[0][0],
        Value::Integer(10)
    );
    assert_eq!(count(&mut db), Value::Integer(3));
}

#[test]
fn rollback_in_a_transaction_ends_the_transaction() {
    let twins = Twins::new("update_conflict_rollback_txn", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("UPDATE t SET b = 'p' WHERE id = 3").unwrap();
    let error = db
        .query("UPDATE OR ROLLBACK t SET a = 20 WHERE id = 1")
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed: t.a"));
    // The change of row 3 is gone, and the transaction is over: a new BEGIN works.
    assert_eq!(
        db.query("SELECT b FROM t WHERE id = 3").unwrap().rows[0][0],
        Value::Text("z".into())
    );
    db.query("BEGIN").unwrap();
    db.query("COMMIT").unwrap();
    drop(db);
    assert!(crate::reference::exec(
        &twins.theirs,
        "BEGIN; UPDATE t SET b = 'p' WHERE id = 3; UPDATE OR ROLLBACK t SET a = 20 WHERE id = 1;",
    )
    .is_err());
    twins.compare(&["t"]);
}

#[test]
fn rollback_with_a_not_null_error() {
    let twins = Twins::new(
        "update_conflict_rollback_null",
        "CREATE TABLE n(a INTEGER NOT NULL); INSERT INTO n VALUES (1);",
    );
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("INSERT INTO n VALUES (2)").unwrap();
    let error = db.query("UPDATE OR ROLLBACK n SET a = NULL").unwrap_err();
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
        "BEGIN; INSERT INTO n VALUES (2); UPDATE OR ROLLBACK n SET a = NULL;",
    )
    .is_err());
    twins.compare(&["n"]);
}

#[test]
fn an_index_made_by_create_index_is_used() {
    let twins = Twins::new(
        "update_conflict_index",
        "CREATE TABLE x(a, b); CREATE UNIQUE INDEX xi ON x(a, b); \
INSERT INTO x VALUES (1, 1), (1, 2), (2, 3);",
    );
    assert!(twins.step("UPDATE OR REPLACE x SET a = 1, b = 1 WHERE b = 3"));
    assert!(twins.step("UPDATE OR IGNORE x SET b = 2 WHERE b = 1"));
    // A NULL never conflicts.
    assert!(twins.step("UPDATE OR REPLACE x SET a = NULL"));
    twins.compare(&["x"]);
}

#[test]
fn error_messages_are_the_same() {
    let twins = Twins::new("update_conflict_messages", SETUP);
    assert!(!twins.step("UPDATE t SET id = 1 WHERE id = 2"));
    assert!(!twins.step("UPDATE t SET a = 10 WHERE id = 2"));
    assert!(!twins.step("UPDATE t SET b = NULL"));
    assert!(!twins.step("UPDATE t SET c = 500"));
    twins.compare(&["t"]);
}

#[test]
fn integrity_check_after_a_replace_of_200_rows() {
    let mut setup =
        String::from("CREATE TABLE big(id INTEGER PRIMARY KEY, u INTEGER UNIQUE, s TEXT); ");
    setup.push_str("INSERT INTO big VALUES ");
    let rows: Vec<String> = (1..=200).map(|i| format!("({i}, {i}, 's{i}')")).collect();
    setup.push_str(&rows.join(", "));
    setup.push(';');
    let twins = Twins::new("update_conflict_big", &setup);
    assert!(twins.step("UPDATE OR REPLACE big SET u = u + 3 WHERE id % 3 = 0"));
    assert!(twins.step("UPDATE OR REPLACE big SET id = id + 100 WHERE id % 5 = 0"));
    twins.compare(&["big"]);
}
