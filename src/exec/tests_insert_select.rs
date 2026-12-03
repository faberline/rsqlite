//! Unit tests of `INSERT ... SELECT`: the rows it writes and its errors, on a
//! database in memory. The differential tests in `tests/it/insert_select.rs`
//! check the same rules against SQLite.

use crate::value::Value;
use crate::{display_value, Database, MemStorage};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        other => display_value(other),
    }
}

/// The rows of `sql`, one string per row: the cells joined by `|`.
fn show(db: &mut Database, sql: &str) -> Vec<String> {
    db.query(sql)
        .unwrap()
        .rows
        .iter()
        .map(|row| row.iter().map(cell).collect::<Vec<_>>().join("|"))
        .collect()
}

fn error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

const SRC: &str = "CREATE TABLE src(id INTEGER PRIMARY KEY, a INTEGER, b TEXT); \
     INSERT INTO src VALUES (1, 10, 'x'), (2, 20, 'y'), (3, NULL, NULL);";

#[test]
fn a_table_copied_into_itself_reads_each_row_once() {
    let mut db = database(SRC);
    // The column list leaves out `id`, so the copies get new rowids.
    db.query("INSERT INTO src(a, b) SELECT a, b FROM src")
        .unwrap();
    assert_eq!(
        show(&mut db, "SELECT id, a, b FROM src ORDER BY id"),
        [
            "1|10|x",
            "2|20|y",
            "3|NULL|NULL",
            "4|10|x",
            "5|20|y",
            "6|NULL|NULL"
        ]
    );
}

#[test]
fn a_column_list_takes_the_rowid_and_the_default() {
    let mut db = database(&format!(
        "{SRC} CREATE TABLE d(id INTEGER PRIMARY KEY, a INTEGER, b TEXT DEFAULT 'd');"
    ));
    db.query("INSERT INTO d(a) SELECT a FROM src WHERE id < 3")
        .unwrap();
    db.query("INSERT INTO d(rowid, b) SELECT id + 100, b FROM src WHERE id = 1")
        .unwrap();
    assert_eq!(
        show(&mut db, "SELECT id, a, b FROM d ORDER BY id"),
        ["1|10|d", "2|20|d", "101|NULL|x"]
    );
}

#[test]
fn a_select_with_order_by_and_limit_writes_its_rows_in_order() {
    let mut db = database(&format!("{SRC} CREATE TABLE d(a INTEGER, b TEXT);"));
    db.query("INSERT INTO d SELECT a, b FROM src ORDER BY id DESC LIMIT 2")
        .unwrap();
    assert_eq!(
        show(&mut db, "SELECT a, b FROM d ORDER BY rowid"),
        ["NULL|NULL", "20|y"]
    );
}

#[test]
fn the_count_of_the_select_must_match_the_targets() {
    let mut db = database(&format!("{SRC} CREATE TABLE d(a, b);"));
    assert_eq!(
        error(&mut db, "INSERT INTO d SELECT a FROM src"),
        "table d has 2 columns but 1 values were supplied"
    );
    assert_eq!(
        error(&mut db, "INSERT INTO d(a) SELECT a, b FROM src"),
        "2 values for 1 columns"
    );
    assert_eq!(show(&mut db, "SELECT count(*) FROM d"), ["0"]);
}

#[test]
fn an_error_in_the_middle_changes_nothing() {
    let mut db = database(&format!(
        "{SRC} CREATE TABLE d(a INTEGER PRIMARY KEY, b TEXT NOT NULL); INSERT INTO d VALUES (3, 'keep');"
    ));
    // Row 3 of `src` has a NULL `b`: the rows before it must not stay.
    assert_eq!(
        error(&mut db, "INSERT INTO d SELECT id + 10, b FROM src"),
        "NOT NULL constraint failed: d.b"
    );
    // Row 3 of `d` exists: the rows before it must not stay.
    assert_eq!(
        error(&mut db, "INSERT INTO d SELECT id, 'z' FROM src"),
        "UNIQUE constraint failed: d.a"
    );
    assert_eq!(show(&mut db, "SELECT a, b FROM d ORDER BY a"), ["3|keep"]);
}

#[test]
fn an_empty_select_writes_nothing() {
    let mut db = database(&format!("{SRC} CREATE TABLE d(a, b);"));
    db.query("INSERT INTO d SELECT a, b FROM src WHERE id > 100")
        .unwrap();
    assert_eq!(show(&mut db, "SELECT count(*) FROM d"), ["0"]);
}
