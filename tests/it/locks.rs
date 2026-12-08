//! The file locks between connections: the SQL errors of a busy database.

use crate::reference::TempDir;
use rsqlite::Database;

#[test]
fn a_commit_waits_for_the_readers() {
    let dir = TempDir::new("lock-commit-busy");
    let path = dir.file("a.db");
    let mut reader = Database::open(&path).unwrap();
    reader.query("CREATE TABLE t(a)").unwrap();
    let mut writer = Database::open(&path).unwrap();

    // The reader keeps SHARED until the end of its transaction.
    reader.query("BEGIN").unwrap();
    reader.query("SELECT * FROM t").unwrap();

    // A statement without BEGIN: the change goes away.
    let err = writer.query("INSERT INTO t VALUES (1)").unwrap_err();
    assert_eq!(err.to_string(), "database is locked");

    // A transaction of BEGIN stays, and COMMIT can run again.
    writer.query("BEGIN").unwrap();
    writer.query("INSERT INTO t VALUES (2)").unwrap();
    let err = writer.query("COMMIT").unwrap_err();
    assert_eq!(err.to_string(), "database is locked");
    reader.query("COMMIT").unwrap();
    writer.query("COMMIT").unwrap();

    let rows = reader.query("SELECT a FROM t").unwrap();
    assert_eq!(format!("{:?}", rows.rows), "[[Integer(2)]]");
}
