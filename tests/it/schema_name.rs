//! The schema name `main` before a table name or an index name, compared with
//! the reference program. Each change is also made on two files (see
//! `write::Twins`).

use crate::differential::{same, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;

const SETUP: &str =
    "CREATE TABLE t(a INTEGER PRIMARY KEY, b); INSERT INTO t VALUES (1,'x'),(2,'y');";

#[test]
fn main_before_a_table_name_matches_the_reference() {
    let dir = TempDir::new("schema-name-read");
    let db = dir.file("a.db");
    reference::exec(&db, SETUP).unwrap();
    same(
        &db,
        &[
            "SELECT * FROM main.t ORDER BY a",
            "SELECT b FROM MAIN.t WHERE a = 2",
            "SELECT * FROM \"main\".t ORDER BY a",
        ],
    );
    same_error(&db, "SELECT * FROM nosuch.t");
}

#[test]
fn main_before_a_table_name_changes_the_same_rows() {
    let twins = Twins::new("schema-name-write", SETUP);
    assert!(twins.step("INSERT INTO main.t VALUES (3,'z')"));
    assert!(twins.step("UPDATE main.t SET b = 'w' WHERE a = 1"));
    assert!(twins.step("DELETE FROM main.t WHERE a = 2"));
    assert!(twins.step("CREATE TABLE main.u(c)"));
    assert!(twins.step("DROP TABLE main.u"));
    assert!(!twins.step("CREATE TABLE nosuch.v(c)"));
    twins.compare(&["t"]);
}

#[test]
fn main_before_an_index_name_creates_the_same_index() {
    let twins = Twins::new("schema-name-index", SETUP);
    assert!(twins.step("CREATE INDEX main.i ON t(b)"));
    assert!(twins.step("CREATE UNIQUE INDEX MAIN.j ON t(a, b)"));
    assert!(twins.step("CREATE INDEX IF NOT EXISTS main.i ON t(b)"));
    assert!(twins.step("INSERT INTO t VALUES (3,'z')"));
    twins.compare(&["t"]);
}
