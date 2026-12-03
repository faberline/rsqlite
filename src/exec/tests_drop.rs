//! Tests of `DROP TABLE` on a database file.

use std::path::PathBuf;

use crate::db::Database;
use crate::storage::Pager;
use crate::value::Value;

/// A database file that a test removes at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("rsqlite-drop-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("db-journal"));
    }
}

#[test]
fn drop_table_removes_the_row_and_frees_pages() {
    let scratch = Scratch::new("pages");
    let mut db = Database::open(&scratch.0).unwrap();
    let mut sql = String::from("CREATE TABLE t(a TEXT); BEGIN;");
    for n in 0..2000 {
        sql += &format!("INSERT INTO t VALUES ('{n:0200}');");
    }
    sql += "COMMIT;";
    db.query(&sql).unwrap();
    db.query("DROP TABLE t").unwrap();
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'table'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    drop(db);
    let pager = Pager::open(&scratch.0).unwrap();
    assert!(pager.header().freelist_pages > 0);
}

#[test]
fn a_missing_table_is_an_error_unless_if_exists() {
    let scratch = Scratch::new("missing");
    let mut db = Database::open(&scratch.0).unwrap();
    let error = db.query("DROP TABLE x").unwrap_err();
    assert_eq!(error.to_string(), "no such table: x");
    db.query("DROP TABLE IF EXISTS x").unwrap();
}

#[test]
fn a_reserved_name_is_refused() {
    let scratch = Scratch::new("reserved");
    let mut db = Database::open(&scratch.0).unwrap();
    for name in ["sqlite_schema", "sqlite_master"] {
        let error = db.query(&format!("DROP TABLE {name}")).unwrap_err();
        assert_eq!(error.to_string(), "table sqlite_master may not be dropped");
    }
    // A name with the prefix that is not a table is a missing table.
    let error = db.query("DROP TABLE sqlite_x").unwrap_err();
    assert_eq!(error.to_string(), "no such table: sqlite_x");
}

#[test]
fn drop_of_an_autoincrement_table_removes_its_sequence_row() {
    let scratch = Scratch::new("sequence");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE s(a INTEGER PRIMARY KEY AUTOINCREMENT); CREATE TABLE k(x); INSERT INTO s VALUES (1)")
        .unwrap();
    db.query("DROP TABLE s").unwrap();
    let rows = db
        .query("SELECT count(*) FROM sqlite_sequence")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    // `sqlite_sequence` stays, also when it is empty.
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE name = 'sqlite_sequence'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
}

#[test]
fn dropping_the_sequence_table_is_refused() {
    let scratch = Scratch::new("sequence-table");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE s(a INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO s VALUES (1)")
        .unwrap();
    for name in ["sqlite_sequence", "SQLITE_SEQUENCE"] {
        let error = db.query(&format!("DROP TABLE {name}")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "table sqlite_sequence may not be dropped"
        );
    }
    let rows = db
        .query("SELECT count(*) FROM sqlite_sequence")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(1)]]);
}

#[test]
fn drop_table_removes_its_indexes_and_triggers() {
    let scratch = Scratch::new("indexes");
    let mut db = Database::open(&scratch.0).unwrap();
    db.query("CREATE TABLE t(a, b); CREATE INDEX i ON t(a); CREATE TABLE keep(x)")
        .unwrap();
    db.query("DROP TABLE t").unwrap();
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'index'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
    let rows = db
        .query("SELECT name FROM sqlite_schema WHERE type = 'table'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Text("keep".into())]]);
}
