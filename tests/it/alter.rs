//! `ALTER TABLE ... RENAME TO`, compared with the reference program. Each test
//! has two files (see `write::Twins`): rsqlite renames the table in one, and
//! the reference program renames it in the other.

use crate::differential::{same, same_error};
use crate::reference;
use crate::write::{check, run, Twins};
use rsqlite::{Database, Value};

/// A table with an automatic index (the `UNIQUE` column), an index on it and
/// a table with a space in its name.
const SETUP: &str = "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE);
    INSERT INTO Foo VALUES (1, 'x'), (2, 'y');
    CREATE INDEX i ON Foo(b);
    CREATE TABLE \"x y\"(c);";

/// The rows of the schema: the rowid, the root page and the text of each.
const SCHEMA: &str =
    "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid";

#[test]
fn rename_gives_the_schema_rows_of_the_reference() {
    // The test name, the old name, the new name and the new name in SQL.
    let cases = [
        ("rename-foo", "Foo", "Bar", "Bar"),
        ("rename-space", "\"x y\"", "z", "z"),
        ("rename-quote", "Foo", "\"q\"\"r\"", "\"q\"\"r\""),
    ];
    for (name, old, new, new_sql) in cases {
        let twins = Twins::new(name, SETUP);
        assert!(twins.step(&format!("ALTER TABLE {old} RENAME TO {new}")));
        assert_eq!(
            reference::query(&twins.ours, SCHEMA).unwrap(),
            reference::query(&twins.theirs, SCHEMA).unwrap(),
            "{old} to {new}"
        );
        twins.compare(&[new_sql]);
    }
}

#[test]
fn the_old_name_is_gone() {
    let twins = Twins::new("alter-old-name", SETUP);
    assert!(twins.step("ALTER TABLE Foo RENAME TO Bar"));
    same_error(&twins.ours, "SELECT * FROM Foo");
    check(&twins.ours);
}

#[test]
fn rename_errors_are_the_same_as_the_reference() {
    let twins = Twins::new("alter-errors", SETUP);
    let refused = [
        "ALTER TABLE nope RENAME TO q",
        "ALTER TABLE Foo RENAME TO \"x y\"",
        "ALTER TABLE Foo RENAME TO i",
        "ALTER TABLE Foo RENAME TO foo",
        "ALTER TABLE Foo RENAME TO sqlite_x",
        "ALTER TABLE sqlite_schema RENAME TO q",
        "ALTER TABLE sqlite_master RENAME TO q",
        // The new name is checked before the schema table is refused.
        "ALTER TABLE sqlite_master RENAME TO Foo",
        "ALTER TABLE Foo RENAME TO sqlite_schema",
        "ALTER TABLE Foo RENAME TO sqlite_master",
    ];
    for sql in refused {
        same_error(&twins.ours, sql);
    }
    // A refused rename changes no schema row.
    let before = reference::query(&twins.ours, SCHEMA).unwrap();
    assert!(!twins.step("ALTER TABLE Foo RENAME TO \"x y\""));
    assert_eq!(reference::query(&twins.ours, SCHEMA).unwrap(), before);
    twins.compare(&["Foo", "\"x y\""]);
}

#[test]
fn a_rename_can_be_rolled_back() {
    let twins = Twins::new("alter-rollback", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("ALTER TABLE Foo RENAME TO Bar").unwrap();
    let rows = db.query("SELECT count(*) FROM Bar").unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(2)]]);
    db.query("ROLLBACK").unwrap();
    drop(db);
    same_error(&twins.ours, "SELECT count(*) FROM Bar");
    twins.compare(&["Foo"]);
}

#[test]
fn rename_changes_the_name_inside_the_table_text() {
    // The name in a CHECK, in a partial index, and after REFERENCES.
    let cases = [
        (
            "ref-check",
            "CREATE TABLE c1(a, b, CHECK (c1.a > 0));",
            "c1",
            "c2",
        ),
        (
            "ref-index",
            "CREATE TABLE c3(a, b); CREATE INDEX c3i ON c3(b) WHERE c3.b > 0;",
            "c3",
            "c4",
        ),
        (
            "ref-self",
            "CREATE TABLE c5(a INTEGER PRIMARY KEY, p REFERENCES c5(a));",
            "c5",
            "c6",
        ),
    ];
    for (name, setup, old, new) in cases {
        let twins = Twins::new(name, setup);
        assert!(twins.step(&format!("ALTER TABLE {old} RENAME TO {new}")));
        assert_eq!(
            reference::query(&twins.ours, SCHEMA).unwrap(),
            reference::query(&twins.theirs, SCHEMA).unwrap(),
            "{old} to {new}"
        );
        twins.compare(&[new]);
    }
}

/// A table with AUTOINCREMENT, so the file has `sqlite_sequence`.
const AUTOINCREMENT: &str =
    "CREATE TABLE seq(a INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO seq VALUES (NULL);";

#[test]
fn the_sequence_table_may_not_be_altered() {
    let twins = Twins::new("alter-sequence", AUTOINCREMENT);
    same_error(&twins.ours, "ALTER TABLE sqlite_sequence RENAME TO q");
    twins.compare(&["seq"]);
}

#[test]
fn a_database_with_autoincrement_is_unsupported() {
    let twins = Twins::new("alter-autoincrement", AUTOINCREMENT);
    let before = reference::query(&twins.ours, SCHEMA).unwrap();
    let error = run(&twins.ours, "ALTER TABLE seq RENAME TO s2").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    assert_eq!(reference::query(&twins.ours, SCHEMA).unwrap(), before);
    twins.compare(&["seq"]);
}

#[test]
fn a_database_with_a_view_is_unsupported() {
    let setup = format!("{SETUP} CREATE VIEW v AS SELECT b FROM Foo;");
    let twins = Twins::new("alter-view", &setup);
    let before = reference::query(&twins.ours, SCHEMA).unwrap();
    let error = run(&twins.ours, "ALTER TABLE Foo RENAME TO Bar").unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    assert_eq!(reference::query(&twins.ours, SCHEMA).unwrap(), before);
    same(&twins.ours, &["SELECT count(*) FROM Foo"]);
}
