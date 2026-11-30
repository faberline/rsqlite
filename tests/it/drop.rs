//! `DROP TABLE`, compared with the reference program. Each test has two files
//! (see `write::Twins`): rsqlite drops the table in one, and the reference
//! program drops it in the other.

use crate::differential::same_error;
use crate::reference::{self, Val};
use crate::write::{check, Twins};
use rsqlite::{Database, Value};

/// A table of 2000 rows, each with a text longer than a page, so each row has
/// overflow pages, and two indexes on the table.
const SETUP: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
    INSERT INTO keep VALUES (1), (2); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%0600d', i), i FROM n; \
    CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b);";

/// One value of a `PRAGMA` on the file.
fn pragma(db: &std::path::Path, name: &str) -> Vec<Vec<Val>> {
    reference::query(db, &format!("PRAGMA {name};")).unwrap()
}

#[test]
fn drop_table_matches_the_reference() {
    let twins = Twins::new("drop", SETUP);
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["keep"]);
}

#[test]
fn the_freed_pages_are_in_the_free_list() {
    let twins = Twins::new("drop-free", SETUP);
    assert!(twins.step("DROP TABLE t"));
    assert_eq!(
        pragma(&twins.ours, "freelist_count"),
        pragma(&twins.theirs, "freelist_count")
    );
    assert_eq!(
        pragma(&twins.ours, "page_count"),
        pragma(&twins.theirs, "page_count")
    );
    let free = pragma(&twins.ours, "freelist_count");
    assert_ne!(free, vec![vec![Val::Int(0)]]);
}

#[test]
fn a_new_table_uses_a_free_page() {
    let twins = Twins::new("drop-reuse", SETUP);
    assert!(twins.step("DROP TABLE t"));
    let before = pragma(&twins.ours, "page_count");
    assert!(twins.step("CREATE TABLE n(a); INSERT INTO n VALUES (1)"));
    let after = pragma(&twins.ours, "page_count");
    assert_eq!(before, after, "the new table took the free pages");
    twins.compare(&["keep", "n"]);
}

#[test]
fn drop_table_errors_match_the_reference() {
    let twins = Twins::new("drop-errors", SETUP);
    for sql in [
        "DROP TABLE nope",
        "DROP TABLE sqlite_schema",
        "DROP TABLE sqlite_master",
        "DROP TABLE sqlite_x",
    ] {
        same_error(&twins.ours, sql);
    }
    let view = Twins::new("drop-view", "CREATE VIEW v AS SELECT 1");
    same_error(&view.ours, "DROP TABLE v");
}

#[test]
fn if_exists_is_the_same() {
    let twins = Twins::new("drop-if-exists", "CREATE TABLE a(x)");
    assert!(twins.step("DROP TABLE IF EXISTS nope; DROP TABLE IF EXISTS a; DROP TABLE IF EXISTS a"));
    twins.compare(&[]);
}

#[test]
fn drop_table_in_a_transaction_rolls_back() {
    let twins = Twins::new("drop-rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN; DROP TABLE t;").unwrap();
    let error = db.query("SELECT count(*) FROM t").unwrap_err();
    assert_eq!(error.to_string(), "no such table: t");
    db.query("ROLLBACK;").unwrap();
    let rows = db.query("SELECT count(*) FROM t").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2000)]]);
    drop(db);
    check(&twins.ours);
}

#[test]
fn drop_table_with_a_unique_constraint_matches() {
    let twins = Twins::new(
        "drop-unique",
        "CREATE TABLE u(x UNIQUE, y); INSERT INTO u VALUES (1, 2)",
    );
    assert!(twins.step("DROP TABLE u"));
    twins.compare(&[]);
}

#[test]
fn drop_table_in_a_file_with_a_trigger_matches() {
    let twins = Twins::new(
        "drop-trigger",
        "CREATE TABLE g(a); CREATE TRIGGER tr AFTER INSERT ON g BEGIN SELECT 1; END;",
    );
    assert!(twins.step("DROP TABLE g"));
    twins.compare(&[]);
}
