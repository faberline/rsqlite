//! `ALTER TABLE`, views and compound `SELECT`, checked with rsqlite alone: the
//! expected values are written here, so these tests run without the
//! reference program.

use crate::reference::TempDir;
use rsqlite::{Database, Value};

/// One expected row: its values as text.
fn row(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

fn text(rows: &[Vec<Value>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|v| match v {
                    Value::Text(s) => s.clone(),
                    Value::Integer(n) => n.to_string(),
                    Value::Null => "NULL".into(),
                    other => format!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

fn database(name: &str, setup: &str) -> (TempDir, Database) {
    let dir = TempDir::new(name);
    let mut db = Database::open(dir.file("local.db")).unwrap();
    db.query(setup).unwrap();
    (dir, db)
}

fn rows(db: &mut Database, sql: &str) -> Vec<Vec<String>> {
    text(&db.query(sql).unwrap().rows)
}

fn error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

const SETUP: &str = "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE); \
    INSERT INTO Foo VALUES (1, 'x'), (2, 'y'); CREATE INDEX i ON Foo(b); \
    CREATE TABLE \"x y\"(c);";

#[test]
fn rename_rewrites_the_schema_rows() {
    let (_dir, mut db) = database("local-rename", SETUP);
    db.query("ALTER TABLE Foo RENAME TO Bar").unwrap();
    assert_eq!(
        rows(
            &mut db,
            "SELECT type, name, tbl_name, rootpage FROM sqlite_schema ORDER BY rowid"
        ),
        [
            row(&["table", "Bar", "Bar", "2"]),
            row(&["index", "sqlite_autoindex_Bar_1", "Bar", "3"]),
            row(&["index", "i", "Bar", "4"]),
            row(&["table", "x y", "x y", "5"]),
        ]
    );
    assert_eq!(
        rows(&mut db, "SELECT sql FROM sqlite_schema WHERE name = 'i'"),
        [row(&["CREATE INDEX i ON \"Bar\"(b)"])]
    );
    assert_eq!(
        rows(&mut db, "SELECT a, b FROM Bar ORDER BY a"),
        [row(&["1", "x"]), row(&["2", "y"])]
    );
}

#[test]
fn rename_to_a_quoted_name_and_back() {
    let (_dir, mut db) = database("local-quoted", SETUP);
    db.query("ALTER TABLE \"x y\" RENAME TO \"q\"\"r\"")
        .unwrap();
    assert_eq!(
        rows(
            &mut db,
            "SELECT name, sql FROM sqlite_schema WHERE name = 'q\"r'"
        ),
        [row(&["q\"r", "CREATE TABLE \"q\"\"r\"(c)"])]
    );
    db.query("ALTER TABLE \"q\"\"r\" RENAME TO z").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM z"), [row(&["0"])]);
}

#[test]
fn rename_errors_are_refused_and_change_nothing() {
    let (_dir, mut db) = database("local-errors", SETUP);
    let before = rows(&mut db, "SELECT name FROM sqlite_schema ORDER BY rowid");
    for (sql, message) in [
        ("ALTER TABLE nope RENAME TO q", "no such table: nope"),
        ("ALTER TABLE i RENAME TO q", "no such table: i"),
        (
            "ALTER TABLE Foo RENAME TO \"x y\"",
            "there is already another table or index with this name: x y",
        ),
        (
            "ALTER TABLE Foo RENAME TO i",
            "there is already another table or index with this name: i",
        ),
        (
            "ALTER TABLE Foo RENAME TO FOO",
            "there is already another table or index with this name: FOO",
        ),
        (
            "ALTER TABLE Foo RENAME TO sqlite_schema",
            "there is already another table or index with this name: sqlite_schema",
        ),
        (
            "ALTER TABLE Foo RENAME TO sqlite_x",
            "object name reserved for internal use: sqlite_x",
        ),
        (
            "ALTER TABLE sqlite_schema RENAME TO q",
            "table sqlite_master may not be altered",
        ),
        (
            "ALTER TABLE sqlite_master RENAME TO Foo",
            "there is already another table or index with this name: Foo",
        ),
        (
            "ALTER TABLE sqlite_master RENAME TO q",
            "table sqlite_master may not be altered",
        ),
    ] {
        assert_eq!(error(&mut db, sql), message, "{sql}");
    }
    assert_eq!(
        rows(&mut db, "SELECT name FROM sqlite_schema ORDER BY rowid"),
        before
    );
}

#[test]
fn a_rename_in_a_transaction_can_be_rolled_back() {
    let (_dir, mut db) = database("local-rollback", SETUP);
    db.query("BEGIN; ALTER TABLE Foo RENAME TO Bar;").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM Bar"), [row(&["2"])]);
    db.query("ROLLBACK;").unwrap();
    assert_eq!(rows(&mut db, "SELECT count(*) FROM Foo"), [row(&["2"])]);
}
