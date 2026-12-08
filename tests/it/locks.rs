//! The file locks between connections and between programs: the errors of
//! a busy database, and files that stay correct.

use crate::reference::{self, Sqlite3, TempDir, Val};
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

#[cfg(unix)]
#[test]
fn a_wal_database_that_sqlite3_has_open_is_busy() {
    let dir = TempDir::new("lock-wal-shm");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "PRAGMA journal_mode = wal; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
    )
    .unwrap();

    // sqlite3 reads: it has the WAL open until it closes.
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "1\n");
    let mut mine = Database::open(&db).unwrap();
    for sql in ["SELECT count(*) FROM t", "INSERT INTO t VALUES (2)"] {
        let err = mine.query(sql).unwrap_err();
        assert!(matches!(err, rsqlite::Error::Busy(_)), "{sql}: {err}");
    }
    drop(other);

    // rsqlite has a transaction: sqlite3 cannot open the WAL. sqlite3 tries
    // again by itself for some seconds, then it gives the error.
    mine.query("BEGIN").unwrap();
    mine.query("INSERT INTO t VALUES (3)").unwrap();
    let mut other = Sqlite3::open(&db);
    let out = other.run("SELECT count(*) FROM t;");
    assert!(out.contains("locking protocol"), "{out}");
    // sqlite3 keeps its lock on the database file while it is open.
    let err = mine.query("COMMIT").unwrap_err();
    assert!(matches!(err, rsqlite::Error::Busy(_)), "{err}");
    drop(other);
    mine.query("COMMIT").unwrap();
    let mut other = Sqlite3::open(&db);
    assert_eq!(other.run("SELECT count(*) FROM t;"), "2\n");
    assert_eq!(other.run("PRAGMA integrity_check;"), "ok\n");
    drop(other);

    let rows = reference::query(&db, "SELECT a FROM t ORDER BY a").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(1)], vec![Val::Int(3)]]);
}
