//! `ALTER TABLE ... RENAME TO`, compared with the reference program. Each test
//! has two files (see `write::Twins`): rsqlite renames the table in one, and
//! the reference program renames it in the other.

use crate::differential::{rsqlite_rows, same_error};
use crate::reference::{self, Val};
use crate::write::{check, run, Twins};
use rsqlite::{Database, Value};

/// A table with a primary key, a `UNIQUE` column (so an automatic index), an
/// explicit index, and a table whose name has a space.
const SETUP: &str = "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE); \
    INSERT INTO Foo VALUES (1, 'x'), (2, 'y'); \
    CREATE INDEX i ON Foo(b); \
    CREATE TABLE \"x y\"(c);";

/// The rows of the schema table, with the rowid and the root page.
const SCHEMA_ROWS: &str =
    "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";

/// The schema rows of the two files are equal.
fn same_schema_rows(twins: &Twins) {
    let ours = reference::query(&twins.ours, SCHEMA_ROWS).unwrap();
    let theirs = reference::query(&twins.theirs, SCHEMA_ROWS).unwrap();
    assert_eq!(ours, theirs);
}

#[test]
fn rename_gives_the_schema_rows_of_the_reference() {
    let twins = Twins::new("alter-rename", SETUP);
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    same_schema_rows(&twins);
    twins.compare(&["Bar"]);

    assert!(twins.step("ALTER TABLE \"x y\" RENAME TO z"));
    same_schema_rows(&twins);
    twins.compare(&["Bar", "z"]);

    assert!(twins.step("ALTER TABLE Bar RENAME TO \"q\"\"r\""));
    same_schema_rows(&twins);
    twins.compare(&["\"q\"\"r\"", "z"]);
}

#[test]
fn the_old_name_is_gone() {
    let twins = Twins::new("alter-old-name", SETUP);
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    same_error(&twins.ours, "SELECT * FROM Foo");
}

#[test]
fn rename_errors_are_the_same() {
    let twins = Twins::new("alter-errors", SETUP);
    for sql in [
        "ALTER TABLE nope RENAME TO q",
        "ALTER TABLE Foo RENAME TO \"x y\"",
        "ALTER TABLE Foo RENAME TO i",
        "ALTER TABLE Foo RENAME TO foo",
        "ALTER TABLE Foo RENAME TO sqlite_x",
        "ALTER TABLE sqlite_schema RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO q",
    ] {
        same_error(&twins.ours, sql);
    }
}

#[test]
fn a_refused_rename_changes_no_schema_row() {
    let twins = Twins::new("alter-refused", SETUP);
    let before = reference::query(&twins.ours, SCHEMA_ROWS).unwrap();
    assert!(!twins.step("ALTER TABLE Foo RENAME TO \"x y\""));
    assert_eq!(reference::query(&twins.ours, SCHEMA_ROWS).unwrap(), before);
    same_schema_rows(&twins);
}

#[test]
fn a_rename_can_be_rolled_back() {
    let twins = Twins::new("alter-rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("ALTER TABLE Foo RENAME TO Bar").unwrap();
    let inside = db.query("SELECT count(*) FROM Bar").unwrap();
    assert!(matches!(inside.rows[0][0], Value::Integer(2)));
    db.query("ROLLBACK").unwrap();
    drop(db);

    let foo = rsqlite_rows(&twins.ours, "SELECT count(*) FROM Foo").unwrap();
    assert_eq!(foo, vec![vec![Val::Int(2)]]);
    let bar = rsqlite_rows(&twins.ours, "SELECT count(*) FROM Bar").unwrap_err();
    assert!(bar.contains("no such table: Bar"), "{bar}");
    check(&twins.ours);
}

#[test]
fn a_database_with_a_view_is_unsupported() {
    let setup = format!("{SETUP} CREATE VIEW v AS SELECT b FROM Foo;");
    let twins = Twins::new("alter-view", &setup);
    let before = reference::query(&twins.ours, SCHEMA_ROWS).unwrap();
    let error = run(&twins.ours, "ALTER TABLE Foo RENAME TO Bar").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    assert_eq!(reference::query(&twins.ours, SCHEMA_ROWS).unwrap(), before);
    check(&twins.ours);
}
