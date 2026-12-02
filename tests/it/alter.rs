//! `ALTER TABLE ... RENAME TO`, compared with the reference program. Each
//! test has two files (see `write::Twins`), and both get the same statements.

use crate::differential::same_error;
use crate::reference::{self, Val};
use crate::write::{check, run, Twins};
use rsqlite::{Database, Value};
use std::path::Path;

/// A table with a rowid key and a `UNIQUE` column (so an automatic index), a
/// named index on it, and a table with a name that needs quote marks.
const SETUP: &str = "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE); \
    INSERT INTO Foo VALUES (1, 'x'), (2, 'y'); CREATE INDEX i ON Foo(b); \
    CREATE TABLE \"x y\"(c);";

/// The schema rows, with their rowid, root page and SQL text.
const ROWS: &str =
    "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";

fn rows(db: &Path) -> Vec<Vec<Val>> {
    reference::query(db, ROWS).unwrap()
}

/// The two files have the same schema rows, and the same rows of `tables`.
fn same_schema(twins: &Twins, tables: &[&str]) {
    assert_eq!(rows(&twins.ours), rows(&twins.theirs));
    twins.compare(tables);
}

#[test]
fn rename_gives_the_schema_rows_of_the_reference() {
    // The old name, the new name, and the new name as a table name in SQL.
    for (name, from, to, table) in [
        ("alter-foo", "Foo", "Bar", "Bar"),
        ("alter-space", "\"x y\"", "z", "z"),
        ("alter-quote", "Foo", "\"q\"\"r\"", "\"q\"\"r\""),
    ] {
        let twins = Twins::new(name, SETUP);
        assert!(twins.step(&format!("ALTER TABLE {from} RENAME TO {to}")));
        same_schema(&twins, &[table]);
    }
}

#[test]
fn the_old_name_is_gone() {
    let twins = Twins::new("alter-old-name", SETUP);
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    same_error(&twins.ours, "SELECT * FROM Foo");
}

#[test]
fn rename_errors_are_the_same_as_the_reference() {
    let twins = Twins::new("alter-errors", SETUP);
    for sql in [
        "ALTER TABLE nope RENAME TO q",
        "ALTER TABLE i RENAME TO q",
        "ALTER TABLE Foo RENAME TO \"x y\"",
        "ALTER TABLE Foo RENAME TO i",
        "ALTER TABLE Foo RENAME TO foo",
        "ALTER TABLE Foo RENAME TO sqlite_x",
        "ALTER TABLE Foo RENAME TO sqlite_schema",
        "ALTER TABLE Foo RENAME TO sqlite_master",
        "ALTER TABLE sqlite_schema RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO Foo",
    ] {
        same_error(&twins.ours, sql);
    }
    same_schema(&twins, &["Foo", "\"x y\""]);
}

#[test]
fn an_internal_table_may_not_be_altered() {
    let twins = Twins::new(
        "alter-sequence",
        "CREATE TABLE s(a INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO s VALUES (1)",
    );
    same_error(&twins.ours, "ALTER TABLE sqlite_sequence RENAME TO q");
}

#[test]
fn a_failed_rename_changes_nothing() {
    let twins = Twins::new("alter-failed", SETUP);
    let before = rows(&twins.ours);
    // The new name is taken by the table `x y`: both programs refuse it.
    assert!(!twins.step("ALTER TABLE Foo RENAME TO \"x y\""));
    assert_eq!(rows(&twins.ours), before);
    same_schema(&twins, &["Foo", "\"x y\""]);
}

#[test]
fn a_rename_can_be_rolled_back() {
    let twins = Twins::new("alter-rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN; ALTER TABLE Foo RENAME TO Bar;").unwrap();
    let rows = db.query("SELECT count(*) FROM Bar").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2)]]);
    db.query("ROLLBACK;").unwrap();
    let rows = db.query("SELECT count(*) FROM Foo").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2)]]);
    let error = db.query("SELECT count(*) FROM Bar").unwrap_err();
    assert_eq!(error.to_string(), "no such table: Bar");
    drop(db);
    check(&twins.ours);
}

#[test]
fn a_database_with_a_view_is_unsupported() {
    let twins = Twins::new(
        "alter-view",
        &format!("{} CREATE VIEW v AS SELECT b FROM Foo;", SETUP),
    );
    let error = run(&twins.ours, "ALTER TABLE Foo RENAME TO Bar").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    same_schema(&twins, &["Foo"]);
}

#[test]
fn a_database_with_autoincrement_is_unsupported() {
    let twins = Twins::new(
        "alter-autoincrement",
        "CREATE TABLE Foo(a INTEGER PRIMARY KEY AUTOINCREMENT, b); INSERT INTO Foo(b) VALUES (1)",
    );
    let error = run(&twins.ours, "ALTER TABLE Foo RENAME TO Bar").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    same_schema(&twins, &["Foo"]);
}

#[test]
fn a_reference_to_the_table_inside_its_own_text_is_renamed() {
    let twins = Twins::new(
        "alter-references",
        "CREATE TABLE c1(a, b, CHECK (c1.a > 0)); \
         CREATE TABLE c2(a, b); CREATE INDEX i2 ON c2(b) WHERE c2.b > 0; \
         CREATE TABLE c3(a INTEGER PRIMARY KEY, p REFERENCES c3(a)); \
         CREATE TABLE c4(c4, b); INSERT INTO c4 VALUES (1, 2);",
    );
    for (from, to) in [("c1", "d1"), ("c2", "d2"), ("c3", "d3"), ("c4", "d4")] {
        assert!(twins.step(&format!("ALTER TABLE {from} RENAME TO {to}")));
    }
    same_schema(&twins, &["d1", "d2", "d3", "d4"]);
}
